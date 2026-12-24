//! The active hours of an on-call schedule's layer and the working hours of an on-call rule name
//! their type under `restrictionType` and, for clients from before OneUptime 18, under its older
//! spelling `restictionType`: a write may give either, an answer has both, and what is stored
//! has the first alone (#18317).

use crate::server::{allow, Caller, Server, TestResult};
use http::{Method, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;

const SPELLINGS: [&str; 2] = ["restrictionType", "restictionType"];

const LAYERS: &str = "/on-call-duty-schedule-layer";
const PEOPLE: &str = "/on-call-duty-schedule-layer-user";

/// Hours with their type under each of `keys`.
fn hours(kind: &str, keys: &[&str]) -> Value {
    let at = |time: &str| json!({ "_type": "DateTime", "value": time });
    let (start, end) = (
        at("2026-01-05T09:00:00.000Z"),
        at("2026-01-05T17:00:00.000Z"),
    );
    let (day, week) = match kind {
        "Daily" => (json!({ "startTime": start, "endTime": end }), json!([])),
        "Weekly" => (
            Value::Null,
            json!([{ "startDay": "Monday", "startTime": start, "endDay": "Monday", "endTime": end }]),
        ),
        _ => (Value::Null, json!([])),
    };
    let mut hours = json!({
        "_type": "RestrictionTimes",
        "value": { "dayRestrictionTimes": day, "weeklyRestrictionTimes": week },
    });
    for key in keys {
        hours["value"][*key] = json!(kind);
    }
    hours
}

async fn start() -> TestResult<Option<(Server, Caller)>> {
    let Some(server) = Server::start().await? else {
        return Ok(None);
    };
    let owners = server.team(&[allow("ProjectOwner", &[])]).await?;
    let owner = server.member_of(&owners).await?;
    Ok(Some((server, owner)))
}

/// What `path` answers `body` with, which it takes.
async fn answer(server: &Server, caller: &Caller, path: &str, body: Value) -> TestResult<Value> {
    let (status, answer) = server.ask(caller, Method::POST, path, body).await?;
    assert_eq!(status, StatusCode::OK, "{path} {answer}");
    Ok(answer)
}

#[tokio::test]
async fn a_layer_is_answered_with_its_type_under_both_spellings() -> TestResult {
    let Some((server, owner)) = start().await? else {
        return Ok(());
    };
    let schedule = json!({ "name": "Primary", "timezone": "Europe/London" });
    let schedule = server
        .create(&owner, "/on-call-duty-policy-schedule", schedule)
        .await?;
    for kind in ["None", "Daily", "Weekly"] {
        let both = hours(kind, &SPELLINGS);
        for spelled in SPELLINGS {
            let new_layer = json!({ "data": {
                "name": format!("{kind} {spelled}"),
                "onCallDutyPolicyScheduleId": schedule,
                "startsAt": "2026-01-05T00:00:00.000Z",
                "handOffTime": "2026-01-12T00:00:00.000Z",
                "restrictionTimes": hours(kind, &[spelled]),
            } });
            let created = answer(&server, &owner, LAYERS, new_layer).await?;
            let layer = created["_id"].as_str().ok_or("no layer")?;
            let person = json!({
                "onCallDutyPolicyScheduleId": schedule,
                "onCallDutyPolicyScheduleLayerId": layer,
                "userId": owner.id,
            });
            server.create(&owner, PEOPLE, person).await?;

            let hours_alone = json!({ "restrictionTimes": true });
            let list = json!({ "query": { "_id": layer }, "select": hours_alone });
            let listed = answer(&server, &owner, &format!("{LAYERS}/get-list"), list).await?;
            let item = json!({ "select": hours_alone });
            let read = format!("{LAYERS}/{layer}/get-item");
            let read = answer(&server, &owner, &read, item).await?;
            let with_a_person = json!({
                "query": { "onCallDutyPolicyScheduleLayerId": layer },
                "select": { "onCallDutyPolicyScheduleLayer": hours_alone },
            });
            let of_a_person = format!("{PEOPLE}/get-list");
            let of_a_person = answer(&server, &owner, &of_a_person, with_a_person).await?;
            for (answered, at) in [
                (&created, "/restrictionTimes"),
                (&listed, "/data/0/restrictionTimes"),
                (&read, "/restrictionTimes"),
                (
                    &of_a_person,
                    "/data/0/onCallDutyPolicyScheduleLayer/restrictionTimes",
                ),
            ] {
                assert_eq!(answered.pointer(at), Some(&both), "{kind} {spelled} {at}");
            }
            let stored: Value = sqlx::query_scalar(
                r#"SELECT "restrictionTimes" FROM "OnCallDutyPolicyScheduleLayer" WHERE "_id" = $1::uuid"#,
            )
            .bind(layer)
            .fetch_one(&server.pool)
            .await?;
            assert_eq!(stored, hours(kind, &SPELLINGS[..1]));
        }
    }
    Ok(())
}

/// Also one whose hours were sent without a type: they say which it is.
#[tokio::test]
async fn an_on_call_rule_is_answered_with_its_type_under_both_spellings() -> TestResult {
    let Some((server, owner)) = start().await? else {
        return Ok(());
    };
    for (path, table) in [
        ("/alert-on-call-rule", "AlertOnCallRule"),
        ("/incident-on-call-rule", "IncidentOnCallRule"),
        ("/alert-episode-on-call-rule", "AlertEpisodeOnCallRule"),
        (
            "/incident-episode-on-call-rule",
            "IncidentEpisodeOnCallRule",
        ),
    ] {
        for kind in ["Daily", "Weekly"] {
            for sent in [&SPELLINGS[..1], &SPELLINGS[1..], &[]] {
                let rule = json!({ "data": {
                    "name": Uuid::new_v4().to_string(),
                    "whenToPage": "Working Hours",
                    "workingHours": hours(kind, sent),
                    "workingHoursTimezone": "Europe/London",
                } });
                let created = answer(&server, &owner, path, rule).await?;
                let both = hours(kind, &SPELLINGS);
                assert_eq!(created["workingHours"], both, "{table} {kind} {sent:?}");
                let stored =
                    format!(r#"SELECT "workingHours" FROM "{table}" WHERE "_id" = $1::uuid"#);
                let stored: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(stored))
                    .bind(created["_id"].as_str().ok_or("no rule")?)
                    .fetch_one(&server.pool)
                    .await?;
                assert_eq!(stored, hours(kind, &SPELLINGS[..1]), "{table} {sent:?}");
            }
        }
    }
    Ok(())
}
