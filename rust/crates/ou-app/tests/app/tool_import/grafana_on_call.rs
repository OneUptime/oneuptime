//! Moving over from Grafana OnCall (#14473): a self-hosted install's OnCall
//! API, at the address the person gave, is answered by a local server
//! standing in for it, and the real importer reads it page by page, plans it
//! and makes what was ticked in a fresh database. The organisation is the one
//! Node's adapter tests read (`GrafanaOnCallFixtures`): three people on two
//! teams; a web schedule whose layer priorities stack office hours over a
//! weekly rotation edited in March over a pair on call together; a calendar
//! schedule in New York; an iCal schedule; and two escalation chains. The
//! test checks what was made (people invited, teams with their members,
//! schedules with their layers and the people on them, the web schedule split
//! in two with its higher layers on top of both parts, policies whose rules
//! wait and page as the chains' steps did) and what the run said of it.

use super::*;
use chrono::DateTime;

const HOST: &str = "oncall.example.com";
const TOKEN: &str = "gr-oncall-token-4f7c2a9e";
/// The address as the person pasted it: the API's own, with `/api/v1` on it.
const API_URL: &str = "https://oncall.example.com/oncall/api/v1/";
const BASE: &str = "https://oncall.example.com/oncall/api/v1";

const ALICE: &str = "U1ALICE00000A";
const BOB: &str = "U2BOB0000000B";
const CAROL: &str = "U3CAROL00000C";
const PLATFORM: &str = "TPLATFORM0001";
const PAYMENTS: &str = "TPAYMENTS0002";
const WEB: &str = "SWEBPRIMARY01";
const CALENDAR: &str = "SCALPAYMENTS2";
const ICAL: &str = "SICALLEGACY03";
const CRITICAL: &str = "FCHAINCRIT001";
const LOW: &str = "FCHAINLOW0002";

// ---------------------------------------------------------------------------
// Grafana OnCall's HTTP API, page-numbered, under the install's /oncall path.
// ---------------------------------------------------------------------------

/// Page `current` of `total` of `list`, as Grafana OnCall answers it.
fn page(list: &str, results: Value, current: u32, total: u32) -> Answer {
    let count = results.as_array().map_or(0, Vec::len);
    let next = if current < total {
        json!(format!("{BASE}/{list}/?page={}", current + 1))
    } else {
        Value::Null
    };
    let previous = if current > 1 {
        json!(format!("{BASE}/{list}/?page={}", current - 1))
    } else {
        Value::Null
    };
    (
        200,
        json!({
            "count": count,
            "next": next,
            "previous": previous,
            "results": results,
            "page_size": 100,
            "current_page_number": current,
            "total_pages": total
        }),
    )
}

fn user(id: &str, username: &str, email: &str, teams: &[&str]) -> Value {
    json!({
        "id": id, "email": email, "username": username, "role": "user",
        "is_phone_number_verified": true, "timezone": "Europe/Berlin", "teams": teams
    })
}

fn grafana_on_call(path: &str, query: &HashMap<String, String>) -> Answer {
    if query.get("perpage").map(String::as_str) != Some("100") {
        return (400, json!({ "detail": "Expected perpage=100." }));
    }
    let number = query.get("page").map_or("1", String::as_str);
    match (path, number) {
        // Two pages: the first says there is a next one.
        ("/oncall/api/v1/users/", "1") => page(
            "users",
            json!([
                user(ALICE, "alice", "alice@example.com", &[PLATFORM]),
                user(BOB, "bob", "Bob@Example.com", &[PLATFORM, PAYMENTS])
            ]),
            1,
            2,
        ),
        ("/oncall/api/v1/users/", "2") => page(
            "users",
            json!([user(CAROL, "carol", "carol@example.com", &[])]),
            2,
            2,
        ),
        ("/oncall/api/v1/teams/", "1") => page(
            "teams",
            json!([
                { "id": PLATFORM, "grafana_id": 11, "name": "Platform", "email": "" },
                { "id": PAYMENTS, "grafana_id": 12, "name": "Payments", "email": "payments@example.com" }
            ]),
            1,
            1,
        ),
        ("/oncall/api/v1/schedules/", "1") => page(
            "schedules",
            json!([
                { "id": WEB, "team_id": PLATFORM, "name": "Platform primary", "type": "web",
                  "time_zone": "Europe/Berlin", "on_call_now": [ALICE],
                  "shifts": ["OOFFICE00001", "ONIGHTS00002", "OPAIR0000003", "OONEOFF00004"] },
                { "id": CALENDAR, "team_id": PAYMENTS, "name": "Payments API", "type": "calendar",
                  "time_zone": "America/New_York", "on_call_now": [CAROL],
                  "shifts": ["OCALDAILY005", "OCALOLD00006"] },
                { "id": ICAL, "team_id": null, "name": "Legacy calendar", "type": "ical",
                  "ical_url_primary": "https://calendar.example.com/oncall.ics", "on_call_now": [] }
            ]),
            1,
            1,
        ),
        ("/oncall/api/v1/on_call_shifts/", "1") => page(
            "on_call_shifts",
            json!([
                // Layer 2: weekday office hours, 08:00-16:00 UTC, a week each.
                { "id": "OOFFICE00001", "schedule": WEB, "team_id": null, "time_zone": null,
                  "name": "Office hours", "type": "rolling_users", "level": 2,
                  "start": "2026-01-05T08:00:00", "rotation_start": "2026-01-05T08:00:00",
                  "duration": 28800, "frequency": "weekly", "interval": 1, "until": null,
                  "week_start": "MO", "by_day": ["MO", "TU", "WE", "TH", "FR"],
                  "by_month": null, "by_monthday": null,
                  "rolling_users": [[CAROL], [ALICE]], "start_rotation_from_user_index": 0 },
                // Layer 1: a weekly 24/7 rotation whose rotation was edited on March 4.
                { "id": "ONIGHTS00002", "schedule": WEB, "team_id": null, "time_zone": null,
                  "name": "Night and weekend", "type": "rolling_users", "level": 1,
                  "start": "2026-01-05T08:00:00", "rotation_start": "2026-03-04T12:00:00",
                  "duration": 604800, "frequency": "weekly", "interval": 1, "until": null,
                  "week_start": "MO", "by_day": null, "by_month": null, "by_monthday": null,
                  "rolling_users": [[ALICE], [BOB]], "start_rotation_from_user_index": 0 },
                // Layer 0: alice and bob on call together, every day.
                { "id": "OPAIR0000003", "schedule": WEB, "team_id": null, "time_zone": null,
                  "name": "Pair support", "type": "rolling_users", "level": 0,
                  "start": "2026-01-05T00:00:00", "rotation_start": "2026-01-05T00:00:00",
                  "duration": 86400, "frequency": "daily", "interval": 1, "until": null,
                  "by_day": null, "by_month": null, "by_monthday": null,
                  "rolling_users": [[ALICE, BOB]], "start_rotation_from_user_index": 0 },
                { "id": "OONEOFF00004", "schedule": WEB, "team_id": null, "time_zone": null,
                  "name": "Launch day", "type": "single_event", "level": 3,
                  "start": "2026-10-20T06:00:00", "rotation_start": "2026-10-20T06:00:00",
                  "duration": 43200, "users": [BOB] },
                // An override: never brought over.
                { "id": "OOVERRIDE007", "schedule": WEB, "team_id": null, "time_zone": null,
                  "name": "Bob covers", "type": "override", "level": 0,
                  "start": "2026-10-09T00:00:00", "rotation_start": "2026-10-09T00:00:00",
                  "duration": 86400, "users": [BOB] },
                // The calendar schedule's: times in New York, from its second group.
                { "id": "OCALDAILY005", "schedule": null, "team_id": PAYMENTS, "time_zone": null,
                  "name": "Payments days", "type": "rolling_users", "level": 0,
                  "start": "2026-02-02T09:00:00", "rotation_start": "2026-02-02T09:00:00",
                  "duration": 28800, "frequency": "daily", "interval": 1,
                  "until": "2099-03-01T00:00:00", "by_day": null, "by_month": null,
                  "by_monthday": null, "rolling_users": [[BOB], [CAROL]],
                  "start_rotation_from_user_index": 1 },
                // A rotation that ended long ago.
                { "id": "OCALOLD00006", "schedule": null, "team_id": null, "time_zone": null,
                  "name": "Old rota", "type": "rolling_users", "level": 0,
                  "start": "2019-01-07T09:00:00", "rotation_start": "2019-01-07T09:00:00",
                  "duration": 604800, "frequency": "weekly", "interval": 1,
                  "until": "2020-01-01T00:00:00", "by_day": null, "by_month": null,
                  "by_monthday": null, "rolling_users": [[BOB]],
                  "start_rotation_from_user_index": 0 }
            ]),
            1,
            1,
        ),
        ("/oncall/api/v1/escalation_chains/", "1") => page(
            "escalation_chains",
            json!([
                { "id": CRITICAL, "name": "Platform critical", "team_id": PLATFORM },
                { "id": LOW, "name": "Low urgency", "team_id": null }
            ]),
            1,
            1,
        ),
        // Out of order on purpose: steps are read by position.
        ("/oncall/api/v1/escalation_policies/", "1") => page(
            "escalation_policies",
            json!([
                { "id": "ET0012", "escalation_chain_id": CRITICAL, "position": 2,
                  "type": "wait", "duration": 300 },
                { "id": "ET0010", "escalation_chain_id": CRITICAL, "position": 0,
                  "type": "notify_on_call_from_schedule", "important": false,
                  "notify_on_call_from_schedule": WEB },
                { "id": "ET0011", "escalation_chain_id": CRITICAL, "position": 1,
                  "type": "notify_persons", "important": true, "persons_to_notify": [BOB] },
                { "id": "ET0013", "escalation_chain_id": CRITICAL, "position": 3,
                  "type": "notify_team_members", "important": false, "team_to_notify": PLATFORM },
                { "id": "ET0014", "escalation_chain_id": CRITICAL, "position": 4,
                  "type": "trigger_webhook", "action_to_trigger": "WHSTATUSBOT01" },
                { "id": "ET0015", "escalation_chain_id": CRITICAL, "position": 5,
                  "type": "wait", "duration": 600 },
                { "id": "ET0016", "escalation_chain_id": CRITICAL, "position": 6,
                  "type": "notify_person_next_each_time", "important": false,
                  "persons_to_notify_next_each_time": [ALICE, CAROL] },
                { "id": "ET0017", "escalation_chain_id": CRITICAL, "position": 7,
                  "type": "notify_if_time_from_to", "notify_if_time_from": "09:00:00Z",
                  "notify_if_time_to": "18:00:00Z" },
                { "id": "ET0018", "escalation_chain_id": CRITICAL, "position": 8,
                  "type": "repeat_escalation" },
                // After the repeat: never runs.
                { "id": "ET0019", "escalation_chain_id": CRITICAL, "position": 9,
                  "type": "notify_whole_channel" },
                { "id": "E00020", "escalation_chain_id": LOW, "position": 0,
                  "type": "wait", "duration": 120 },
                { "id": "E00021", "escalation_chain_id": LOW, "position": 1,
                  "type": "notify_user_group", "important": false,
                  "group_to_notify": "GSLACKGROUP01" },
                { "id": "E00022", "escalation_chain_id": LOW, "position": 2,
                  "type": "notify_persons", "important": false, "persons_to_notify": [CAROL] },
                { "id": "E00023", "escalation_chain_id": LOW, "position": 3, "type": "resolve" }
            ]),
            1,
            1,
        ),
        _ => (404, json!({ "detail": "Not found." })),
    }
}

// ---------------------------------------------------------------------------
// What the import made.
// ---------------------------------------------------------------------------

/// One layer of a schedule the import made, with the people on it in order.
#[derive(Debug)]
struct Layer {
    name: String,
    order: Option<i32>,
    starts_at: Option<DateTime<Utc>>,
    interval_type: Value,
    restriction_type: Value,
    users: Vec<String>,
}

/// One escalation rule of a policy the import made, and whom it pages.
#[derive(Debug)]
struct Rule {
    minutes: Option<i32>,
    users: Vec<String>,
    teams: Vec<String>,
    schedules: Vec<String>,
}

fn at(text: &str) -> TestResult<DateTime<Utc>> {
    Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
}

fn has_note(entry: &Value, code: &str) -> bool {
    entry["notes"]
        .as_array()
        .is_some_and(|notes| notes.iter().any(|note| note["code"] == code))
}

fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}

/// The ids `sql` selects for `id`, sorted.
async fn ids_of(project: &Project, sql: &'static str, id: &str) -> TestResult<Vec<String>> {
    let ids: Vec<String> = sqlx::query_scalar(sql)
        .bind(id)
        .fetch_all(&project.pool)
        .await?;
    Ok(sorted(ids))
}

async fn member_count(project: &Project, team: &str, user: &str) -> TestResult<i64> {
    project
        .count(
            r#"SELECT COUNT(*) FROM "TeamMember" WHERE "teamId" = $1::uuid AND "userId" = $2::uuid"#,
            &[team, user],
        )
        .await
}

async fn timezone_of(project: &Project, schedule: &str) -> TestResult<Option<String>> {
    Ok(sqlx::query_scalar(
        r#"SELECT "timezone" FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1::uuid"#,
    )
    .bind(schedule)
    .fetch_one(&project.pool)
    .await?)
}

async fn layers_of(project: &Project, schedule: &str) -> TestResult<Vec<Layer>> {
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS id, "name", "order", "startsAt", "rotation", "restrictionTimes"
             FROM "OnCallDutyPolicyScheduleLayer"
            WHERE "onCallDutyPolicyScheduleId" = $1::uuid ORDER BY "order""#,
    )
    .bind(schedule)
    .fetch_all(&project.pool)
    .await?;
    let mut layers = Vec::new();
    for row in rows {
        let id: String = row.try_get("id")?;
        let users: Vec<String> = sqlx::query_scalar(
            r#"SELECT "userId"::text FROM "OnCallDutyPolicyScheduleLayerUser"
                WHERE "onCallDutyPolicyScheduleLayerId" = $1::uuid ORDER BY "order""#,
        )
        .bind(id.as_str())
        .fetch_all(&project.pool)
        .await?;
        let rotation: Value = row.try_get("rotation")?;
        let restriction: Value = row.try_get("restrictionTimes")?;
        layers.push(Layer {
            name: row.try_get("name")?,
            order: row.try_get("order")?,
            starts_at: row.try_get("startsAt")?,
            interval_type: rotation["value"]["intervalType"].clone(),
            restriction_type: restriction["value"]["restrictionType"].clone(),
            users,
        });
    }
    Ok(layers)
}

async fn rules_of(project: &Project, policy: &str) -> TestResult<Vec<Rule>> {
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS id, "escalateAfterInMinutes" FROM "OnCallDutyPolicyEscalationRule"
            WHERE "onCallDutyPolicyId" = $1::uuid ORDER BY "order""#,
    )
    .bind(policy)
    .fetch_all(&project.pool)
    .await?;
    let mut rules = Vec::new();
    for row in rows {
        let id: String = row.try_get("id")?;
        rules.push(Rule {
            minutes: row.try_get("escalateAfterInMinutes")?,
            users: ids_of(
                project,
                r#"SELECT "userId"::text FROM "OnCallDutyPolicyEscalationRuleUser"
                    WHERE "onCallDutyPolicyEscalationRuleId" = $1::uuid"#,
                &id,
            )
            .await?,
            teams: ids_of(
                project,
                r#"SELECT "teamId"::text FROM "OnCallDutyPolicyEscalationRuleTeam"
                    WHERE "onCallDutyPolicyEscalationRuleId" = $1::uuid"#,
                &id,
            )
            .await?,
            schedules: ids_of(
                project,
                r#"SELECT "onCallDutyPolicyScheduleId"::text FROM "OnCallDutyPolicyEscalationRuleSchedule"
                    WHERE "onCallDutyPolicyEscalationRuleId" = $1::uuid"#,
                &id,
            )
            .await?,
        });
    }
    Ok(rules)
}

async fn repeat_of(project: &Project, policy: &str) -> TestResult<(Option<bool>, Option<i32>)> {
    let row = sqlx::query(
        r#"SELECT "repeatPolicyIfNoOneAcknowledges", "repeatPolicyIfNoOneAcknowledgesNoOfTimes"
             FROM "OnCallDutyPolicy" WHERE "_id" = $1::uuid"#,
    )
    .bind(policy)
    .fetch_one(&project.pool)
    .await?;
    Ok((row.try_get(0)?, row.try_get(1)?))
}

#[tokio::test]
async fn a_grafana_oncall_install_is_read_at_its_own_address_and_imported_with_its_layers_and_chains(
) -> TestResult {
    let Some(project) = project().await? else {
        return Ok(());
    };
    let body = json!({ "source": "GrafanaOnCall", "apiUrl": API_URL, "apiKey": TOKEN });
    let (transport, seen) = serve(HOST, TOKEN, grafana_on_call).await?;
    let (run_id, preview) = project.read(transport.clone(), body.clone()).await?;

    // Every list was read at the address given, under its path, page by page:
    // each page asked for by its number, never by the link a page carries.
    let requests = seen.lock().map_err(|_| "the requests")?.clone();
    for list in [
        "users",
        "teams",
        "schedules",
        "on_call_shifts",
        "escalation_chains",
        "escalation_policies",
    ] {
        let first = format!("/oncall/api/v1/{list}/?page=1&perpage=100");
        assert!(requests.contains(&first), "{first}: {requests:?}");
    }
    let second_page = "/oncall/api/v1/users/?page=2&perpage=100".to_string();
    assert!(requests.contains(&second_page), "{requests:?}");
    assert_eq!(requests.len(), 7, "{requests:?}");
    // A self-hosted install is named by its host.
    assert_eq!(preview["run"]["accountName"], HOST);
    let kept: Option<Value> = project.run(&run_id).await?.try_get("snapshot")?;
    let kept = kept.ok_or("what was read is kept for the preview")?;
    assert!(!kept.to_string().contains(TOKEN), "the token is never kept");

    let items = &preview["plan"]["items"];
    let people = [ALICE, BOB, CAROL].map(|id| format!("Person:{id}"));
    for key in &people {
        assert_eq!(item(items, key)?["action"], "Invite", "{key}");
        assert_eq!(item(items, key)?["isSelectedByDefault"], true, "{key}");
    }
    for key in [format!("Team:{PLATFORM}"), format!("Team:{PAYMENTS}")] {
        assert_eq!(item(items, &key)?["action"], "Create", "{key}");
    }
    // The pair on call together splits the web schedule in two.
    let web = item(items, &format!("OnCallSchedule:{WEB}"))?;
    assert_eq!(web["action"], "Create", "{web}");
    assert_eq!(web["summary"]["scheduleCount"], 2, "{web}");
    assert_eq!(web["summary"]["layerCount"], 4, "{web}");
    assert_eq!(web["summary"]["timezone"], "Europe/Berlin", "{web}");
    for code in ["ScheduleSplit", "RotationLayers", "RotationOneOff"] {
        assert!(has_note(web, code), "{code}: {web}");
    }
    let calendar = item(items, &format!("OnCallSchedule:{CALENDAR}"))?;
    assert_eq!(calendar["summary"]["layerCount"], 1, "{calendar}");
    assert!(has_note(calendar, "RotationEnded"), "{calendar}");
    // An iCal schedule comes over empty, with why.
    let ical = item(items, &format!("OnCallSchedule:{ICAL}"))?;
    assert_eq!(ical["action"], "Create", "{ical}");
    assert_eq!(ical["summary"]["layerCount"], 0, "{ical}");
    assert!(has_note(ical, "ScheduleFromCalendarLink"), "{ical}");
    let critical = item(items, &format!("OnCallPolicy:{CRITICAL}"))?;
    assert_eq!(critical["summary"]["levelCount"], 3, "{critical}");
    assert_eq!(critical["summary"]["repeatTimes"], 5, "{critical}");
    for code in [
        "PolicyWebhookStep",
        "PolicyRoundRobin",
        "PolicyConditionalStep",
    ] {
        assert!(has_note(critical, code), "{code}: {critical}");
    }
    let low = item(items, &format!("OnCallPolicy:{LOW}"))?;
    assert_eq!(low["summary"]["levelCount"], 1, "{low}");
    assert!(has_note(low, "PolicyFirstStepWaits"), "{low}");

    let report = project.import(transport, &run_id, &preview).await?;
    for key in &people {
        assert_eq!(outcome_of(&report, key)?, "Invited", "{key}: {report}");
    }
    for key in [
        format!("Team:{PLATFORM}"),
        format!("Team:{PAYMENTS}"),
        format!("OnCallSchedule:{WEB}"),
        format!("OnCallSchedule:{CALENDAR}"),
        format!("OnCallSchedule:{ICAL}"),
        format!("OnCallPolicy:{CRITICAL}"),
        format!("OnCallPolicy:{LOW}"),
    ] {
        assert_eq!(outcome_of(&report, &key)?, "Created", "{key}: {report}");
    }

    // The people, invited to the members team, and their teams.
    let alice = project.user_id("alice@example.com").await?;
    let bob = project.user_id("bob@example.com").await?;
    let carol = project.user_id("carol@example.com").await?;
    let invite_team = preview["plan"]["defaultInviteTeamId"]
        .as_str()
        .ok_or("an invite team")?
        .to_string();
    for user in [&alice, &bob, &carol] {
        assert_eq!(
            member_count(&project, &invite_team, user).await?,
            1,
            "invited to the members team"
        );
    }
    let platform = project.id_of("Team", "Platform").await?;
    let payments = project.id_of("Team", "Payments").await?;
    for (team, user, count) in [
        (&platform, &alice, 1),
        (&platform, &bob, 1),
        (&platform, &carol, 0),
        (&payments, &bob, 1),
        (&payments, &alice, 0),
    ] {
        assert_eq!(
            member_count(&project, team, user).await?,
            count,
            "{team} {user}"
        );
    }

    // The web schedule, as two schedules: its higher layers sit on top of
    // both parts, and the second part is named after its own layer.
    let primary = project
        .id_of("OnCallDutyPolicySchedule", "Platform primary")
        .await?;
    let pair = project
        .id_of(
            "OnCallDutyPolicySchedule",
            "Platform primary (Pair support (2))",
        )
        .await?;
    for (schedule, pair_layer, pair_user) in [
        (&primary, "Pair support (1)", &alice),
        (&pair, "Pair support (2)", &bob),
    ] {
        assert_eq!(
            timezone_of(&project, schedule).await?.as_deref(),
            Some("Europe/Berlin")
        );
        let layers = layers_of(&project, schedule).await?;
        assert_eq!(
            layers
                .iter()
                .map(|layer| (layer.name.as_str(), layer.order))
                .collect::<Vec<_>>(),
            vec![
                ("Office hours", Some(1)),
                ("Night and weekend", Some(2)),
                (pair_layer, Some(3))
            ],
            "{layers:?}"
        );
        assert_eq!(
            layers
                .iter()
                .map(|layer| layer.users.clone())
                .collect::<Vec<_>>(),
            vec![
                vec![carol.clone(), alice.clone()],
                vec![alice.clone(), bob.clone()],
                vec![pair_user.clone()]
            ],
            "{layers:?}"
        );
        assert_eq!(
            layers
                .iter()
                .map(|layer| (layer.interval_type.clone(), layer.restriction_type.clone()))
                .collect::<Vec<_>>(),
            vec![
                (json!("Week"), json!("Weekly")),
                (json!("Week"), json!("None")),
                (json!("Day"), json!("None"))
            ],
            "{layers:?}"
        );
        // The rotation edited on March 4 starts from the week under way then.
        assert_eq!(
            layers
                .iter()
                .map(|layer| layer.starts_at)
                .collect::<Vec<_>>(),
            vec![
                Some(at("2026-01-05T08:00:00Z")?),
                Some(at("2026-03-02T08:00:00Z")?),
                Some(at("2026-01-05T00:00:00Z")?)
            ],
            "{layers:?}"
        );
        assert_eq!(
            project
                .count(r#"SELECT COUNT(*) FROM "OnCallDutyPolicyScheduleOwnerTeam" WHERE "onCallDutyPolicyScheduleId" = $1::uuid AND "teamId" = $2::uuid"#, &[schedule.as_str(), platform.as_str()])
                .await?,
            1,
            "Platform owns {schedule}"
        );
    }

    // The calendar schedule keeps its zone and starts from the group it names.
    let payments_api = project
        .id_of("OnCallDutyPolicySchedule", "Payments API")
        .await?;
    assert_eq!(
        timezone_of(&project, &payments_api).await?.as_deref(),
        Some("America/New_York")
    );
    let layers = layers_of(&project, &payments_api).await?;
    assert_eq!(layers.len(), 1, "the rotation that ended is left out");
    let days = layers.first().ok_or("the Payments days layer")?;
    assert_eq!(days.name, "Payments days");
    assert_eq!(days.order, Some(1));
    assert_eq!(days.users, vec![carol.clone(), bob.clone()]);
    assert_eq!(days.interval_type, "Day");
    assert_eq!(days.restriction_type, "Daily");
    assert_eq!(days.starts_at, Some(at("2026-02-02T14:00:00Z")?));
    assert_eq!(
        project
            .count(r#"SELECT COUNT(*) FROM "OnCallDutyPolicyScheduleOwnerTeam" WHERE "onCallDutyPolicyScheduleId" = $1::uuid AND "teamId" = $2::uuid"#, &[payments_api.as_str(), payments.as_str()])
            .await?,
        1
    );
    let legacy = project
        .id_of("OnCallDutyPolicySchedule", "Legacy calendar")
        .await?;
    assert_eq!(
        timezone_of(&project, &legacy).await?.as_deref(),
        Some("UTC")
    );
    assert!(layers_of(&project, &legacy).await?.is_empty());

    // The chains, as policies: the steps between two waits page together,
    // a wait is the level's, and a repeat repeats the policy five times.
    let critical = project
        .id_of("OnCallDutyPolicy", "Platform critical")
        .await?;
    assert_eq!(repeat_of(&project, &critical).await?, (Some(true), Some(5)));
    let rules = rules_of(&project, &critical).await?;
    assert_eq!(
        rules.iter().map(|rule| rule.minutes).collect::<Vec<_>>(),
        vec![Some(5), Some(10), Some(30)],
        "{rules:?}"
    );
    let first = rules.first().ok_or("the first rule")?;
    assert_eq!(first.users, vec![bob.clone()], "{rules:?}");
    // Whoever is on call in both parts of the split schedule.
    assert_eq!(
        first.schedules,
        sorted(vec![primary.clone(), pair.clone()]),
        "{rules:?}"
    );
    assert!(first.teams.is_empty(), "{rules:?}");
    let second = rules.get(1).ok_or("the second rule")?;
    assert_eq!(second.teams, vec![platform.clone()], "{rules:?}");
    assert!(
        second.users.is_empty() && second.schedules.is_empty(),
        "{rules:?}"
    );
    let third = rules.get(2).ok_or("the third rule")?;
    assert_eq!(
        third.users,
        sorted(vec![alice.clone(), carol.clone()]),
        "{rules:?}"
    );
    assert!(
        third.teams.is_empty() && third.schedules.is_empty(),
        "{rules:?}"
    );
    assert_eq!(
        project
            .count(r#"SELECT COUNT(*) FROM "OnCallDutyPolicyOwnerTeam" WHERE "onCallDutyPolicyId" = $1::uuid AND "teamId" = $2::uuid"#, &[critical.as_str(), platform.as_str()])
            .await?,
        1
    );
    let low = project.id_of("OnCallDutyPolicy", "Low urgency").await?;
    assert_eq!(repeat_of(&project, &low).await?, (Some(false), Some(0)));
    let rules = rules_of(&project, &low).await?;
    assert_eq!(
        rules.iter().map(|rule| rule.minutes).collect::<Vec<_>>(),
        vec![Some(30)],
        "{rules:?}"
    );
    assert_eq!(
        rules.first().ok_or("the low urgency rule")?.users,
        vec![carol.clone()]
    );
    assert_eq!(
        project
            .count(
                r#"SELECT COUNT(*) FROM "OnCallDutyPolicyOwnerTeam" WHERE "onCallDutyPolicyId" = $1::uuid"#,
                &[low.as_str()]
            )
            .await?,
        0
    );

    // Every record made is remembered, finished, against this run: three
    // people, two teams, four schedules (the web schedule is two) and two
    // policies.
    assert_eq!(
        project
            .count(r#"SELECT COUNT(*) FROM "ToolImportRecord" WHERE "toolImportRunId" = $1::uuid AND "isComplete" = true"#, &[run_id.as_str()])
            .await?,
        11
    );

    // Read again, everything is there already: nothing is made twice, and
    // the web schedule is both its parts.
    let (transport, _) = serve(HOST, TOKEN, grafana_on_call).await?;
    let (_, again) = project.read(transport, body).await?;
    let again_items = &again["plan"]["items"];
    let again_web = item(again_items, &format!("OnCallSchedule:{WEB}"))?;
    assert_eq!(again_web["action"], "AlreadyImported", "{again_web}");
    assert_eq!(again_web["existingRecordId"], json!(primary), "{again_web}");
    assert_eq!(
        again_web["additionalRecordIds"],
        json!([pair]),
        "{again_web}"
    );
    assert_eq!(
        item(again_items, &format!("OnCallPolicy:{CRITICAL}"))?["action"],
        "AlreadyImported"
    );
    assert_eq!(
        item(again_items, &format!("Team:{PLATFORM}"))?["action"],
        "AlreadyImported"
    );
    assert_eq!(
        item(again_items, &format!("Person:{ALICE}"))?["action"],
        "Match"
    );
    Ok(())
}

/// Reads Grafana OnCall at `api_url` as a server does, through the egress
/// guard, with `settings`; answers the run as the read left it.
async fn read_through_the_guard(
    project: &Project,
    settings: &RunSettings,
    api_url: &str,
) -> TestResult<(ExecuteOutcome, sqlx::postgres::PgRow)> {
    let run_id = runs::start_read(
        &project.pool,
        settings,
        &project.project_id,
        &project.owner_id,
        &json!({ "source": "GrafanaOnCall", "apiUrl": api_url, "apiKey": TOKEN }),
        Utc::now(),
    )
    .await?;
    let deps = ExecuteDeps {
        settings: settings.clone(),
        guards_given_addresses: true,
        ..project.executor(LocalTransport::new(HashMap::new()))
    };
    let outcome = runs::execute_run(&deps, &run_id).await?;
    Ok((outcome, project.run(&run_id).await?))
}

#[tokio::test]
async fn an_address_the_egress_guard_refuses_is_never_called_and_the_run_says_why() -> TestResult {
    let Some(project) = project().await? else {
        return Ok(());
    };
    // A service on the server's own loopback, which no import may reach.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let inside = format!("http://{}/oncall", listener.local_addr()?);
    let own_network = RunSettings {
        blocks_private_addresses: false,
        ..project.settings.clone()
    };
    let cloud = RunSettings {
        blocks_private_addresses: true,
        ..project.settings.clone()
    };
    for (settings, api_url, reason) in [
        (
            &own_network,
            inside.as_str(),
            "Grafana OnCall host 127.0.0.1 is not allowed: loopback address.",
        ),
        (
            &own_network,
            "https://169.254.169.254/latest",
            "Grafana OnCall host 169.254.169.254 is not allowed: link-local address (cloud metadata range).",
        ),
        (
            &cloud,
            "https://10.0.3.7/oncall",
            "Grafana OnCall host 10.0.3.7 is not allowed: private network address.",
        ),
    ] {
        let (outcome, run) = read_through_the_guard(&project, settings, api_url).await?;
        assert_eq!(outcome, ExecuteOutcome::Failed(reason.to_string()), "{api_url}");
        assert_eq!(run.try_get::<String, _>("status")?, "Failed", "{api_url}");
        assert_eq!(
            run.try_get::<Option<String>, _>("error")?.as_deref(),
            Some(reason)
        );
        assert_eq!(
            run.try_get::<Option<String>, _>("apiKey")?,
            None,
            "the token is dropped"
        );
        assert_eq!(run.try_get::<Option<Value>, _>("snapshot")?, None);
    }
    let knocked =
        tokio::time::timeout(std::time::Duration::from_millis(200), listener.accept()).await;
    assert!(knocked.is_err(), "the loopback service was called");

    // Where private networks are kept off, the token goes out over https only.
    let refused = runs::start_read(
        &project.pool,
        &cloud,
        &project.project_id,
        &project.owner_id,
        &json!({ "source": "GrafanaOnCall", "apiUrl": inside, "apiKey": TOKEN }),
        Utc::now(),
    )
    .await
    .err()
    .ok_or("plain http is refused on OneUptime Cloud")?;
    assert_eq!(
        refused.to_string(),
        "The Grafana OnCall API URL must start with https://."
    );
    Ok(())
}
