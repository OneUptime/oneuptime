//! The alert, incident and episode on-call rules: what one may say about when it pages, whom an
//! alert rule's conditions may name, and the pages OneUptime AI holds for a rule that changes
//! (#16812).

use super::support::{refusal, TestResult, World};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{DeleteBy, InteractionProps};
use ou_model_hooks::{AiFirstResponderHandoff, AiFirstResponderHandoffRelay};
use ou_schema_ir::find_pg_table;
use serde_json::{json, Map, Value};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

const ALERT_RULE: &str = "AlertOnCallRule";
const INCIDENT_RULE: &str = "IncidentOnCallRule";
const EPISODE_RULES: [&str; 2] = ["AlertEpisodeOnCallRule", "IncidentEpisodeOnCallRule"];
const RUN: &str = "OnCallDutyPolicyExecutionLog";

/// The pages OneUptime AI was asked to hand off: the project, the policies, why.
type HandedOff = (Uuid, Vec<Uuid>, String);

#[derive(Debug, Default)]
struct RecordedHandoffs(Mutex<Vec<HandedOff>>);

impl RecordedHandoffs {
    fn take(&self) -> Vec<HandedOff> {
        self.0
            .lock()
            .map(|mut handed_off| std::mem::take(&mut *handed_off))
            .unwrap_or_default()
    }
}

#[async_trait]
impl AiFirstResponderHandoff for RecordedHandoffs {
    async fn hand_off_for_policies(&self, project_id: Uuid, policy_ids: &[Uuid], reason: &str) {
        if let Ok(mut handed_off) = self.0.lock() {
            handed_off.push((project_id, policy_ids.to_vec(), reason.to_string()));
        }
    }
}

fn window(start_day: Value, start: &str, end_day: Value, end: &str) -> Value {
    let at = |time: &str| json!({"_type": "DateTime", "value": time});
    json!({"startDay": start_day, "startTime": at(start), "endDay": end_day, "endTime": at(end)})
}

fn weekly(windows: &[Value]) -> Value {
    json!({
        "_type": "RestrictionTimes",
        "value": {
            "restrictionType": "Weekly",
            "dayRestrictionTimes": null,
            "weeklyRestrictionTimes": windows,
        },
    })
}

/// 09:00 to 17:00 in UTC on the Monday in 2026-01-05's week.
fn monday() -> Value {
    weekly(&[window(
        json!("Monday"),
        "2026-01-05T09:00:00.000Z",
        json!("Monday"),
        "2026-01-05T17:00:00.000Z",
    )])
}

fn owned_by(ids: &[String]) -> Value {
    json!({
        "schemaVersion": 1,
        "filterCondition": "All",
        "filters": [{"field": "alertOwners", "operator": "HasAnyOf", "value": ids}],
    })
}

#[tokio::test]
async fn a_rule_that_waits_for_working_hours_has_hours_that_open() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let never_opens = weekly(&[window(
        json!("Monday"),
        "2026-01-05T09:00:00.000Z",
        json!("Tuesday"),
        "2026-01-05T09:00:00.000Z",
    )]);
    for table in [
        ALERT_RULE,
        INCIDENT_RULE,
        EPISODE_RULES[0],
        EPISODE_RULES[1],
    ] {
        let create = async |mut rule: Value| {
            rule["name"] = json!(format!("Rule {}", Uuid::new_v4()));
            world.create(table, rule, &owner).await
        };
        for (rule, sentence) in [
            (
                json!({"whenToPage": "Working Hours"}),
                "Set the working hours to page in.",
            ),
            (
                json!({"whenToPage": "Working Hours", "workingHours": monday()}),
                "Choose the time zone the working hours are in.",
            ),
            (
                json!({"whenToPage": "Working Hours", "workingHours": monday(), "workingHoursTimezone": "Mars/Base"}),
                "Choose the time zone the working hours are in.",
            ),
            (
                json!({"whenToPage": "Working Hours", "workingHours": weekly(&[]), "workingHoursTimezone": "UTC"}),
                "Add at least one window of working hours.",
            ),
            (
                json!({"whenToPage": "Working Hours", "workingHours": never_opens, "workingHoursTimezone": "UTC"}),
                "Each window of working hours must end at a different time than it starts.",
            ),
            (
                json!({"whenToPage": "Office Hours"}),
                "When to Page is \"Right Away\" or \"Working Hours\" or \"After OneUptime AI\".",
            ),
            // The days of a window are judged for a rule that pages right away too.
            (
                json!({
                    "workingHours": weekly(&[window(
                        json!("Tuesday"),
                        "2026-01-05T09:00:00.000Z",
                        json!("Tuesday"),
                        "2026-01-06T17:00:00.000Z",
                    )]),
                    "workingHoursTimezone": "Europe/London",
                }),
                "workingHours.value.weeklyRestrictionTimes[0].startTime is 2026-01-05T09:00:00.000Z, a Monday in Europe/London, the rule's time zone, but its startDay is Tuesday. A window of working hours is on the days it names: date its startTime on a Tuesday, such as 2026-01-06T09:00:00.000Z, or set its startDay to Monday.",
            ),
        ] {
            assert_eq!(refusal(create(rule).await), sentence, "{table}");
        }
        let days_left_out = weekly(&[window(
            Value::Null,
            "2026-01-05T09:00:00.000Z",
            Value::Null,
            "2026-01-05T17:00:00.000Z",
        )]);
        let rule = create(json!({
            "whenToPage": "Working Hours",
            "workingHours": days_left_out,
            "workingHoursTimezone": "Europe/London",
        }))
        .await?;
        assert_eq!(world.row(table, rule).await?["workingHours"], monday());
    }
    Ok(())
}

#[tokio::test]
async fn oneuptime_ai_responds_first_to_alerts_and_incidents_for_up_to_half_an_hour() -> TestResult
{
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let after_ai = |minutes: Value| {
        json!({
            "name": format!("Rule {}", Uuid::new_v4()),
            "whenToPage": "After OneUptime AI",
            "aiHoldTimeInMinutes": minutes,
        })
    };
    for table in [ALERT_RULE, INCIDENT_RULE] {
        world.create(table, after_ai(json!(30)), &owner).await?;
        for minutes in [json!(0), json!(31), json!(2.5)] {
            assert_eq!(
                refusal(world.create(table, after_ai(minutes), &owner).await),
                "OneUptime AI Hold Time In Minutes is a whole number from 1 to 30."
            );
        }
    }
    for table in EPISODE_RULES {
        assert_eq!(
            refusal(world.create(table, after_ai(json!(10)), &owner).await),
            "After OneUptime AI is for alert and incident on-call rules: OneUptime AI investigates alerts and incidents, not episodes."
        );
    }
    Ok(())
}

/// Each rule an update writes is judged as it will be: one with hours may wait for them, and one
/// without may not, and then neither is changed.
#[tokio::test]
async fn an_update_is_judged_by_each_rule_it_writes() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let hours = json!({
        "name": "Has hours",
        "workingHours": monday(),
        "workingHoursTimezone": "Europe/London",
    });
    let with_hours = world.insert(INCIDENT_RULE, hours).await?;
    let without = world
        .insert(INCIDENT_RULE, json!({"name": "Has none"}))
        .await?;
    let wait = json!({"whenToPage": "Working Hours"});
    let both = [with_hours, without];
    assert_eq!(
        refusal(
            world
                .update(INCIDENT_RULE, &both, wait.clone(), &owner)
                .await
        ),
        "Set the working hours to page in."
    );
    let when = async || world.stored(INCIDENT_RULE, "whenToPage", &both).await;
    assert_eq!(when().await?, ["Right Away", "Right Away"]);
    world
        .update(INCIDENT_RULE, &[with_hours], wait, &owner)
        .await?;
    assert_eq!(when().await?, ["Working Hours", "Right Away"]);

    // The hours a rule waits for may not be taken from it.
    for taken in [
        json!({"workingHours": null}),
        json!({"workingHoursTimezone": null}),
    ] {
        let refused = refusal(
            world
                .update(INCIDENT_RULE, &both, taken.clone(), &owner)
                .await,
        );
        assert!(
            [
                "Set the working hours to page in.",
                "Choose the time zone the working hours are in."
            ]
            .contains(&refused.as_str()),
            "{taken}: {refused}"
        );
    }
    Ok(())
}

/// 09:00 to 17:00 in London is 09:00 to 17:00 in New York, on the same day.
#[tokio::test]
async fn a_rule_given_another_time_zone_keeps_its_hours_on_the_clock() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let mut rules = Vec::new();
    for hours in [monday(), monday(), Value::Null] {
        let rule = json!({
            "name": format!("Rule {}", Uuid::new_v4()),
            "workingHours": hours,
            "workingHoursTimezone": "Europe/London",
        });
        rules.push(world.insert(ALERT_RULE, rule).await?);
    }
    let to = |zone: &str| json!({"workingHoursTimezone": zone});
    // One value is written to every rule: those with other hours, or with none, are changed on
    // their own.
    assert_eq!(
        refusal(world.update(ALERT_RULE, &rules, to("America/New_York"), &owner).await),
        "This update gives on-call rules with different working hours a new time zone, which keeps each rule's hours on its clock. Change each rule's time zone on its own, or send workingHours with it."
    );
    let hours = async || world.stored(ALERT_RULE, "workingHours", &rules).await;
    assert_eq!(hours().await?, [monday(), monday(), Value::Null]);

    world
        .update(ALERT_RULE, &rules[..2], to("America/New_York"), &owner)
        .await?;
    let in_new_york = weekly(&[window(
        json!("Monday"),
        "2026-01-05T14:00:00.000Z",
        json!("Monday"),
        "2026-01-05T22:00:00.000Z",
    )]);
    assert_eq!(
        hours().await?,
        [in_new_york.clone(), in_new_york, Value::Null]
    );
    world
        .update(ALERT_RULE, &rules[2..], to("Asia/Tokyo"), &owner)
        .await?;
    assert_eq!(
        world
            .stored(ALERT_RULE, "workingHoursTimezone", &rules)
            .await?,
        ["America/New_York", "America/New_York", "Asia/Tokyo"]
    );
    Ok(())
}

/// The form sends every window with each save: one a rule holds already is kept, though its days
/// and its times read apart, and moved with the rule's zone it is still held.
#[tokio::test]
async fn hours_are_judged_against_those_the_rule_holds_in_its_own_zone() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let read_apart =
        |start: &str, end: &str| weekly(&[window(json!("Monday"), start, json!("Monday"), end)]);
    let held = read_apart("2026-01-07T09:00:00.000Z", "2026-01-07T17:00:00.000Z");
    let mut rules = Vec::new();
    for (hours, zone) in [(held.clone(), "Europe/London"), (monday(), "Asia/Tokyo")] {
        let rule = json!({
            "name": format!("Rule {}", Uuid::new_v4()),
            "workingHours": hours,
            "workingHoursTimezone": zone,
        });
        rules.push(world.insert(ALERT_RULE, rule).await?);
    }
    let save = |hours: &Value| json!({"name": "Saved", "workingHours": hours});
    world
        .update(ALERT_RULE, &rules[..1], save(&held), &owner)
        .await?;
    let moved = json!({
        "workingHours": read_apart("2026-01-07T14:00:00.000Z", "2026-01-07T22:00:00.000Z"),
        "workingHoursTimezone": "America/New_York",
        "whenToPage": "Working Hours",
    });
    world.update(ALERT_RULE, &rules[..1], moved, &owner).await?;
    let refused = refusal(
        world
            .update(ALERT_RULE, &rules[1..], save(&held), &owner)
            .await,
    );
    assert!(
        refused.contains("a Wednesday in Asia/Tokyo, the rule's time zone"),
        "{refused}"
    );

    // 20:00 in UTC is a Monday in New York and a Tuesday in Tokyo.
    let days_left_out = weekly(&[window(
        Value::Null,
        "2026-01-05T20:00:00.000Z",
        Value::Null,
        "2026-01-05T22:00:00.000Z",
    )]);
    assert_eq!(
        refusal(world.update(ALERT_RULE, &rules, save(&days_left_out), &owner).await),
        "This update writes working hours to on-call rules in different time zones, where a day a window leaves out reads otherwise. Name each window's startDay and endDay."
    );
    assert_eq!(
        world
            .stored(ALERT_RULE, "workingHoursTimezone", &rules)
            .await?,
        ["America/New_York", "Asia/Tokyo"]
    );
    Ok(())
}

#[tokio::test]
async fn an_alert_owner_condition_names_people_and_teams_of_the_rules_project() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let elsewhere = world.add_project("Elsewhere").await?;
    let theirs = world
        .insert(
            "Team",
            json!({"name": "Theirs", "slug": "theirs", "projectId": elsewhere}),
        )
        .await?;
    let stranger = world.add_user("eve").await?;
    let invited = world.add_user("ida").await?;
    let invitation =
        json!({"teamId": world.team, "userId": invited, "hasAcceptedInvitation": false});
    world.insert("TeamMember", invitation).await?;
    let ours = [world.owner, world.team, invited].map(|id| id.to_string());
    let not_ours = |id: Uuid| {
        format!("An owner condition names a person or team that is not in this project: {id}. Pick people and teams of the project.")
    };

    // Ids are written as the database writes them. A person invited is picked as any member is.
    let said = ours.clone().map(|id| format!(" {} ", id.to_uppercase()));
    let rule = json!({"name": "Ours", "criteria": owned_by(&said)});
    let rule = world.create(ALERT_RULE, rule, &owner).await?;
    assert_eq!(
        world.row(ALERT_RULE, rule).await?["criteria"],
        owned_by(&ours)
    );

    for id in [theirs, stranger] {
        let named = owned_by(&[ours[0].clone(), id.to_string()]);
        let created = json!({"name": "Theirs", "criteria": named});
        assert_eq!(
            refusal(world.create(ALERT_RULE, created, &owner).await),
            not_ours(id)
        );
        let data = json!({"criteria": named});
        assert_eq!(
            refusal(world.update(ALERT_RULE, &[rule], data, &owner).await),
            not_ours(id)
        );
    }

    // Someone who left stays in the rule that names them, and in no other.
    let left = owned_by(&[stranger.to_string()]);
    let names_them = world
        .insert(ALERT_RULE, json!({"name": "Named them", "criteria": left}))
        .await?;
    let data = json!({"criteria": left, "description": "Saved"});
    world
        .update(ALERT_RULE, &[names_them], data.clone(), &owner)
        .await?;
    assert_eq!(
        refusal(
            world
                .update(ALERT_RULE, &[names_them, rule], data, &owner)
                .await
        ),
        not_ours(stranger)
    );
    assert_eq!(
        world
            .stored(ALERT_RULE, "description", &[names_them, rule])
            .await?,
        [json!("Saved"), Value::Null]
    );
    Ok(())
}

/// A policy, and an alert rule or incident rule that lets OneUptime AI respond first for it.
async fn rule_after_ai(world: &World, table: &str, policies: &[Uuid]) -> TestResult<Uuid> {
    let policies: Vec<Value> = policies.iter().map(|id| json!({"_id": id})).collect();
    let rule = json!({
        "name": format!("Rule {}", Uuid::new_v4()),
        "isEnabled": true,
        "whenToPage": "After OneUptime AI",
        "onCallDutyPolicies": policies,
    });
    Ok(world.create(table, rule, &world.as_owner()).await?)
}

async fn policy(world: &World) -> TestResult<Uuid> {
    let name = format!("Policy {}", Uuid::new_v4());
    world
        .insert("OnCallDutyPolicy", json!({"name": name, "slug": name}))
        .await
}

const STOPPED_HOLDING: &str = "The on-call rule no longer lets OneUptime AI respond first.";

#[tokio::test]
async fn a_rule_that_stops_waiting_for_oneuptime_ai_hands_its_pages_to_people() -> TestResult {
    let handoffs = Arc::new(RecordedHandoffs::default());
    let relay = AiFirstResponderHandoffRelay::new();
    relay.fill(handoffs.clone());
    let world = World::with(|deps| deps.with_ai_first_responder_handoff(relay)).await?;
    let world = ou_testkit::or_skip!(world);
    let owner = world.as_owner();
    let mut policies = [
        policy(&world).await?,
        policy(&world).await?,
        policy(&world).await?,
    ];
    policies.sort_unstable();
    for table in [ALERT_RULE, INCIDENT_RULE] {
        let first = rule_after_ai(&world, table, &policies[..2]).await?;
        let second = rule_after_ai(&world, table, &policies[1..]).await?;
        let rules = [first, second];

        // A write that leaves the rules waiting for OneUptime AI hands off nothing.
        for data in [
            json!({"description": "Saved", "aiHoldTimeInMinutes": 5}),
            json!({"whenToPage": "After OneUptime AI", "isEnabled": true}),
        ] {
            world.update(table, &rules, data, &owner).await?;
            assert_eq!(handoffs.take(), []);
        }

        // An update of several rules hands off the policies of all of them, once.
        let all = vec![(
            world.project,
            policies.to_vec(),
            STOPPED_HOLDING.to_string(),
        )];
        for data in [
            json!({"isEnabled": false}),
            json!({"whenToPage": "Right Away"}),
        ] {
            world.update(table, &rules, data, &owner).await?;
            assert_eq!(handoffs.take(), all);
        }

        // One removed hands off its own, whoever removes it.
        world.delete(table, &[first], &owner).await?;
        let firsts = vec![(
            world.project,
            policies[..2].to_vec(),
            STOPPED_HOLDING.to_string(),
        )];
        assert_eq!(handoffs.take(), firsts);
        let query = Map::from_iter([("_id".to_string(), json!(second))]);
        let delete_by = DeleteBy::new(query, InteractionProps::root());
        let descriptor = find_pg_table(table).ok_or("the rule's table")?;
        world.svc.hard_delete_by(descriptor, delete_by).await?;
        let seconds = vec![(
            world.project,
            policies[1..].to_vec(),
            STOPPED_HOLDING.to_string(),
        )];
        assert_eq!(handoffs.take(), seconds);
    }
    Ok(())
}

/// Until the server hands these hooks the engine, the runs that wait are due at once for the
/// worker that pages the runs whose time has come.
#[tokio::test]
async fn a_page_held_for_a_rule_that_stops_waiting_is_due_at_once() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let (held_for, other) = (policy(&world).await?, policy(&world).await?);
    let rule = rule_after_ai(&world, ALERT_RULE, &[held_for]).await?;
    let later = Utc::now() + Duration::minutes(20);
    let run = async |policy: Uuid, status: &str, outcome: Value| {
        let run = json!({
            "onCallDutyPolicyId": policy,
            "status": status,
            "statusMessage": "Waiting for OneUptime AI.",
            "aiHoldOutcome": outcome,
            "pagingStartsAt": later,
            "userNotificationEventType": "Alert Created",
        });
        world.insert(RUN, run).await
    };
    let held = run(held_for, "Waiting", json!("Holding")).await?;
    let others = [
        run(other, "Waiting", json!("Holding")).await?,
        // One that waits for working hours, not for OneUptime AI.
        run(held_for, "Waiting", Value::Null).await?,
        run(held_for, "Completed", json!("Handed off")).await?,
    ];
    let before = world.stored(RUN, "pagingStartsAt", &others).await?;

    let data = json!({"isEnabled": false});
    world
        .update(ALERT_RULE, &[rule], data, &world.as_owner())
        .await?;
    let started = world.row(RUN, held).await?;
    assert_eq!(started["status"], "Scheduled");
    assert_eq!(started["aiHoldOutcome"], "Handed off");
    assert_eq!(started["pagingStartedEarlyReason"], STOPPED_HOLDING);
    let starts_at: DateTime<Utc> = serde_json::from_value(started["pagingStartsAt"].clone())?;
    assert!(
        starts_at <= Utc::now() + Duration::seconds(5),
        "{starts_at}"
    );
    assert_eq!(world.stored(RUN, "pagingStartsAt", &others).await?, before);
    Ok(())
}
