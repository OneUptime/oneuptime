//! What the dialog before a test page shows (#17999): by which of their methods a test reaches a
//! person, whom a policy's test reaches and through what, which targets reach nobody and why, and
//! how many messages it sends. The test that is sent after it does the same.

use crate::blocked_project_pages_pg::written;
use crate::on_call_world::{
    run_sql, Kind, Level, OnCallWorld, Severity, TestResult, ADA, BOB, CAT, DAN, EVE, FAY, PROJECT,
};
use axum::http::{Method, StatusCode};
use chrono::{DateTime, Duration, DurationRound, SecondsFormat, Utc};
use ou_domain_incidents::on_their_way;
use ou_i18n::node_dates::friendly_server_date;
use serde_json::{json, Value};
use uuid::Uuid;

/// A way to reach a person: its channel, the table it is kept in, the column by which a rule
/// names it, and where it goes.
#[derive(Clone, Copy)]
struct Way {
    channel: &'static str,
    table: &'static str,
    rule_column: &'static str,
    address_column: &'static str,
    address: &'static str,
}

const EMAIL: Way = Way {
    channel: "Email",
    table: "UserEmail",
    rule_column: "userEmailId",
    address_column: "email",
    address: "pager@example.com",
};
const SMS: Way = Way {
    channel: "SMS",
    table: "UserSMS",
    rule_column: "userSmsId",
    address_column: "phone",
    address: "+15551230001",
};
const CALL: Way = Way {
    channel: "Call",
    table: "UserCall",
    rule_column: "userCallId",
    address_column: "phone",
    address: "+15551230002",
};
const WHATSAPP: Way = Way {
    channel: "WhatsApp",
    table: "UserWhatsApp",
    rule_column: "userWhatsAppId",
    address_column: "phone",
    address: "+15551230003",
};
const TELEGRAM: Way = Way {
    channel: "Telegram",
    table: "UserTelegram",
    rule_column: "userTelegramId",
    address_column: "telegramChatId",
    address: "7000001",
};

/// Whether a person's rules name the ways they can be reached.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Rules {
    NameEach,
    NameNone,
}

/// Has `person` reached by these `ways` only, all of them verified.
async fn reached_by(w: &OnCallWorld, person: Uuid, ways: &[Way], rules: Rules) -> TestResult {
    let mut forget = format!(r#"DELETE FROM "UserNotificationRule" WHERE "userId" = '{person}';"#);
    for way in [EMAIL, SMS, CALL, WHATSAPP, TELEGRAM] {
        forget.push_str(&format!(
            r#"DELETE FROM "{}" WHERE "userId" = '{person}';"#,
            way.table
        ));
    }
    run_sql(&w.pool, forget).await?;
    for way in ways {
        let method = json!({
            "projectId": PROJECT, "userId": person, "isVerified": true,
            "verificationCode": "123456", way.address_column: way.address,
        });
        let method = written(&w.pool, way.table, method).await?;
        if rules == Rules::NameEach {
            let rule = json!({
                "projectId": PROJECT, "userId": person, way.rule_column: method,
                "ruleType": "When incident on-call policy is executed",
                "incidentSeverityId": Kind::Incident.severity(Severity::Critical),
                "notifyAfterMinutes": 0, "isOptOut": false,
            });
            written(&w.pool, "UserNotificationRule", rule).await?;
        }
    }
    Ok(())
}

/// Turns SMS, calls, WhatsApp and Telegram on or off in the project.
async fn turn_paid_channels(w: &OnCallWorld, are_on: bool) -> TestResult {
    run_sql(
        &w.pool,
        format!(
            r#"UPDATE "Project" SET "enableSmsNotifications" = {are_on},
                   "enableCallNotifications" = {are_on}, "enableWhatsAppNotifications" = {are_on},
                   "enableTelegramNotifications" = {are_on}
               WHERE "_id" = '{PROJECT}'"#
        ),
    )
    .await
}

/// Has the project fall back on the methods people verified, or not.
async fn fall_back(w: &OnCallWorld, is_on: bool) -> TestResult {
    let is_off = !is_on;
    let sql = format!(r#"UPDATE "Project" SET "disableOnCallNotificationFallback" = {is_off}"#);
    run_sql(&w.pool, sql).await
}

/// A schedule with Ada on call for four hours a day from `begins`, and nobody meant to be on
/// call the rest of the day.
async fn office_hours(w: &OnCallWorld, begins: DateTime<Utc>) -> TestResult<Uuid> {
    let schedule = w.schedule("Office", &[ADA]).await?;
    let hours = json!({"_type": "RestrictionTimes", "value": {
        "restictionType": "Daily",
        "dayRestrictionTimes": {"startTime": begins, "endTime": begins + Duration::hours(4)},
        "weeklyRestrictionTimes": [],
    }});
    run_sql(
        &w.pool,
        format!(
            r#"UPDATE "OnCallDutyPolicySchedule"
               SET "timezone" = 'Asia/Tokyo', "coversOnlyActiveHours" = true
               WHERE "_id" = '{schedule}';
               UPDATE "OnCallDutyPolicyScheduleLayer" SET "restrictionTimes" = '{hours}'
               WHERE "onCallDutyPolicyScheduleId" = '{schedule}'"#
        ),
    )
    .await?;
    Ok(schedule)
}

/// What the server answers Ada about a test for a critical incident of `whom`.
async fn ask(w: &OnCallWorld, path: &str, whom: Value) -> TestResult<Value> {
    ask_about(w, path, Kind::Incident, whom).await
}

/// The same about a test for a critical record of `kind`.
async fn ask_about(w: &OnCallWorld, path: &str, kind: Kind, mut whom: Value) -> TestResult<Value> {
    whom["recordKind"] = json!(kind.table());
    whom["severityId"] = json!(kind.severity(Severity::Critical));
    match w.send(ADA, Method::POST, path, Some(&whom)).await? {
        (StatusCode::OK, answer) => Ok(answer),
        (status, answer) => Err(format!("{path}: {status} {answer}").into()),
    }
}

const PREVIEW: &str = "/on-call-test-page/preview";
const PAGE_PERSON: &str = "/on-call-test-page/page-person";

async fn preview(w: &OnCallWorld, whom: Value) -> TestResult<Value> {
    ask(w, PREVIEW, whom).await
}

/// By which of `person`'s methods the page of their last test went out, or was tried.
async fn tried(w: &OnCallWorld, person: Uuid) -> TestResult<Vec<String>> {
    on_their_way::finish().await;
    let columns = [EMAIL, SMS, CALL, WHATSAPP, TELEGRAM].map(|way| {
        format!(
            r#"SELECT '{}' AS "channel" FROM "UserOnCallLogTimeline"
               WHERE "userId" = $1 AND "{}" IS NOT NULL"#,
            way.channel, way.rule_column
        )
    });
    Ok(
        sqlx::query_scalar(sqlx::AssertSqlSafe(columns.join(" UNION ALL ")))
            .bind(person)
            .fetch_all(&w.pool)
            .await?,
    )
}

/// How many messages of each paid channel a test sends.
fn messages(cost: &Value) -> [&Value; 4] {
    ["smsCount", "callCount", "whatsAppCount", "telegramCount"].map(|count| &cost[count])
}

fn codes(warnings: &Value) -> Vec<&str> {
    warnings
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|warning| warning["code"].as_str())
        .collect()
}

/// A person whose rules do not cover the severity is shown what the fallback picks, and nothing
/// else is counted. The test goes there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_a_rule_the_dialog_shows_what_the_fallback_picks() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    turn_paid_channels(&w, true).await?;
    reached_by(&w, BOB, &[EMAIL, SMS, CALL], Rules::NameNone).await?;
    reached_by(&w, CAT, &[SMS, CALL], Rules::NameNone).await?;
    reached_by(&w, ADA, &[EMAIL, SMS], Rules::NameNone).await?;

    for (person, name, kind, picked, counted) in [
        (BOB, "Bob Kahn", "Member", &EMAIL, [0, 0, 0, 0]),
        // A number alone: it pays for the SMS.
        (CAT, "Cat Stevens", "Member", &SMS, [1, 0, 0, 0]),
        (ADA, "Ada Lovelace", "Self", &EMAIL, [0, 0, 0, 0]),
    ] {
        let shown = preview(&w, json!({ "userId": person })).await?;
        let mut method = json!({
            "channel": picked.channel, "notifyAfterMinutes": 0, "isVerified": true,
            "canAcknowledge": true, "isFallback": true,
        });
        // Only the person themselves is shown where it goes.
        if person == ADA {
            method["address"] = json!(picked.address);
        }
        let says = "No on-call rule covers this severity: like a real page, the test falls back to the method above.";
        assert_eq!(shown["kind"], kind);
        assert_eq!(
            shown["people"],
            json!([{
                "userId": person, "userName": name, "methods": [method],
                "hasNoRule": true, "isOptedOut": false, "warnings": [says],
                "warningCodes": [{ "code": "NoRuleFallsBackToListed", "message": says }],
            }])
        );
        assert_eq!(
            messages(&shown["cost"]),
            counted.map(|count| json!(count)).each_ref()
        );

        ask(&w, PAGE_PERSON, json!({ "userId": person })).await?;
        assert_eq!(tried(&w, person).await?, [picked.channel], "{name}");
    }
    Ok(())
}

/// A page of an episode goes by other rules than one of an incident or an alert, and each by those
/// for its severity: so does the test of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_test_goes_by_the_rules_for_the_kind_of_page_that_it_stands_in_for() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    turn_paid_channels(&w, true).await?;
    for (person, tested) in [BOB, CAT, DAN, FAY].into_iter().zip(Kind::ALL) {
        reached_by(&w, person, &[EMAIL, SMS], Rules::NameNone).await?;
        // Email is for the page that is tested, and SMS for all others.
        let mut rules = String::new();
        for kind in Kind::ALL {
            for severity in [Severity::Critical, Severity::Low] {
                let is_tested = kind == tested && severity == Severity::Critical;
                let way = if is_tested { EMAIL } else { SMS };
                rules.push_str(&format!(
                    r#"INSERT INTO "UserNotificationRule" ("version", "projectId", "userId",
                           "ruleType", "{}", "{}", "notifyAfterMinutes", "isOptOut")
                       SELECT 1, "projectId", "userId", '{}', '{}', "_id", 0, false
                       FROM "{}" WHERE "userId" = '{person}';"#,
                    kind.severity_column(),
                    way.rule_column,
                    kind.rule_type(),
                    kind.severity(severity),
                    way.table
                ));
            }
        }
        run_sql(&w.pool, rules).await?;

        let whom = json!({ "userId": person });
        let shown = ask_about(&w, PREVIEW, tested, whom.clone()).await?;
        assert_eq!(
            shown["people"][0]["methods"],
            json!([{
                "channel": "Email", "notifyAfterMinutes": 0, "isVerified": true,
                "canAcknowledge": true,
            }]),
            "{tested:?}"
        );
        assert_eq!(shown["people"][0]["warnings"], json!([]), "{tested:?}");

        let sent = ask_about(&w, PAGE_PERSON, tested, whom).await?;
        assert_eq!(tried(&w, person).await?, [EMAIL.channel], "{tested:?}");
        let run = sent["executionLogId"].as_str().ok_or("no run")?;
        let result = format!("/on-call-test-page/result/{run}");
        let result = w.request(ADA, Method::GET, &result).await?;
        assert_eq!(result["recordKind"], tested.table());
        assert_eq!(result["severityName"], "Critical");
    }
    Ok(())
}

/// Rules for incidents alone leave the pages of episodes and alerts to the fallback, and the
/// dialog says so. A test of anything else than these four is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_person_without_rules_for_episodes_is_shown_as_one() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    reached_by(&w, BOB, &[EMAIL], Rules::NameEach).await?;
    let whom = json!({ "userId": BOB });
    for kind in Kind::ALL {
        let shown = ask_about(&w, PREVIEW, kind, whom.clone()).await?;
        let has_no_rule = kind != Kind::Incident;
        assert_eq!(shown["people"][0]["hasNoRule"], has_no_rule, "{kind:?}");
        let warned = codes(&shown["people"][0]["warningCodes"]);
        let expected = ["NoRuleFallsBackToListed"];
        assert_eq!(warned, expected[..usize::from(has_no_rule)], "{kind:?}");
    }

    let mut of_a_monitor = whom;
    of_a_monitor["recordKind"] = json!("Monitor");
    of_a_monitor["severityId"] = json!(Kind::Incident.severity(Severity::Critical));
    let refused = w.send(ADA, Method::POST, PREVIEW, Some(&of_a_monitor));
    let (status, refused) = refused.await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(
        refused["message"],
        "Say which kind of page to test, as recordKind: Incident, IncidentEpisode, Alert, AlertEpisode."
    );
    Ok(())
}

/// A channel that the project has off is warned about, with who can turn it on, for a method that
/// a rule names and for one that the fallback would have picked. Nothing on it is counted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_channel_that_the_project_has_off_is_warned_about() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    turn_paid_channels(&w, false).await?;
    let ways = [
        (SMS, "SMS is off", "it"),
        (CALL, "Phone calls are off", "them"),
        (WHATSAPP, "WhatsApp is off", "it"),
        (TELEGRAM, "Telegram is off", "it"),
    ];
    let off = |way: &Way, is_off: &str, it: &str| {
        json!({
            "code": "ChannelOff",
            "channel": way.channel,
            "message": format!("{is_off} in this project. A Project Owner, a Billing Admin or someone with Manage Billing can turn {it} on in Project Settings > Notifications > Notification Channels."),
        })
    };

    // Their rules go through these channels alone, and the fallback has none of them left.
    let by_rules = |code: &str, channels: &[&str], becomes: &str| {
        json!({
            "code": code, "channels": channels,
            "message": format!("Every on-call rule for this severity goes through a channel that is off ({}), {becomes}", channels.join(", ")),
        })
    };
    reached_by(&w, BOB, &[SMS, CALL, WHATSAPP, TELEGRAM], Rules::NameEach).await?;
    let shown = preview(&w, json!({ "userId": BOB })).await?;
    let mut warned = vec![by_rules(
        "ChannelsOffNothingToFallBackTo",
        &["SMS", "Call", "WhatsApp", "Telegram"],
        "and no other verified method can be used instead, so nothing is sent.",
    )];
    warned.extend(ways.iter().map(|(way, is_off, it)| off(way, is_off, it)));
    assert_eq!(shown["people"][0]["warningCodes"], json!(warned));
    assert_eq!(shown["people"][0]["hasNoRule"], json!(false));
    assert_eq!(
        shown["people"][0]["methods"].as_array().map(Vec::len),
        Some(4)
    );
    assert_eq!(
        messages(&shown["cost"]),
        [0, 0, 0, 0].map(|count| json!(count)).each_ref()
    );

    // With no rule, the fallback has none of them left either: each is why.
    warned[0] = json!({
        "code": "NoRuleNothingToFallBackTo",
        "message": "No on-call rule covers this severity, and no verified method can be used instead: the test sends nothing.",
    });
    reached_by(&w, BOB, &[SMS, CALL, WHATSAPP, TELEGRAM], Rules::NameNone).await?;
    let shown = preview(&w, json!({ "userId": BOB })).await?;
    assert_eq!(shown["people"][0]["methods"], json!([]));
    assert_eq!(shown["people"][0]["warningCodes"], json!(warned));

    // Where the fallback still picks something, the channels that are off are not what matters.
    for (way, is_off, it) in ways {
        let warning = off(&way, is_off, it);
        reached_by(&w, CAT, &[way], Rules::NameNone).await?;
        let shown = preview(&w, json!({ "userId": CAT })).await?;
        assert_eq!(shown["people"][0]["warningCodes"][1], warning);
    }
    reached_by(&w, CAT, &[EMAIL, SMS], Rules::NameNone).await?;
    let shown = preview(&w, json!({ "userId": CAT })).await?;
    assert_eq!(
        codes(&shown["people"][0]["warningCodes"]),
        ["NoRuleFallsBackToListed"]
    );

    // An address they verified, and rules by channels that are off: the test goes to the address,
    // unless the project turned that off.
    for (person, (way, is_off, it)) in [BOB, CAT, DAN, FAY].into_iter().zip(ways) {
        reached_by(&w, person, &[way], Rules::NameEach).await?;
        let address = json!({
            "projectId": PROJECT, "userId": person, "isVerified": true, "verificationCode": "123456",
            EMAIL.address_column: EMAIL.address,
        });
        written(&w.pool, EMAIL.table, address).await?;

        fall_back(&w, false).await?;
        let shown = preview(&w, json!({ "userId": person })).await?;
        let by_rules_alone = by_rules(
            "ChannelsOffNoFallback",
            &[way.channel],
            "and this project does not fall back to verified methods, so nothing is sent.",
        );
        let warned = json!([by_rules_alone, off(&way, is_off, it)]);
        assert_eq!(shown["people"][0]["warningCodes"], warned);
        assert_eq!(shown["people"][0]["methods"][0]["channel"], way.channel);

        fall_back(&w, true).await?;
        let shown = preview(&w, json!({ "userId": person })).await?;
        let instead = by_rules(
            "ChannelsOffFallsBack",
            &[way.channel],
            "so their other verified methods are used instead.",
        );
        let warned = json!([instead, off(&way, is_off, it)]);
        assert_eq!(shown["people"][0]["warningCodes"], warned);
        assert_eq!(shown["people"][0]["methods"][0]["channel"], EMAIL.channel);
        assert_eq!(shown["people"][0]["methods"][0]["isFallback"], true);
        let to_them = json!({ "userId": person });
        ask(&w, PAGE_PERSON, to_them).await?;
        assert_eq!(tried(&w, person).await?, [EMAIL.channel], "{}", way.channel);
    }
    Ok(())
}

/// Rules that name only a method that is not verified send nothing either (#17996): the dialog
/// names the method and says what the test does instead.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rules_that_name_a_method_that_is_not_verified_are_warned_about() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    turn_paid_channels(&w, true).await?;
    reached_by(&w, BOB, &[SMS], Rules::NameEach).await?;
    let not_verified =
        format!(r#"UPDATE "UserSMS" SET "isVerified" = false WHERE "userId" = '{BOB}'"#);
    run_sql(&w.pool, not_verified).await?;
    let warned = |ending: &str, becomes: &str| {
        json!([
            {
                "code": format!("UnusableMethods{ending}"), "channels": ["SMS"],
                "message": format!("Every on-call rule for this severity names a method that cannot be used (SMS), {becomes}"),
            },
            {
                "code": "MethodNotVerified", "channel": "SMS",
                "message": "This SMS method is not verified, so the test can't use it.",
            },
        ])
    };
    let to_them = json!({ "userId": BOB });
    let shown = preview(&w, to_them.clone()).await?;
    let nothing_left = "and no other verified method can be used instead, so nothing is sent.";
    assert_eq!(
        shown["people"][0]["warningCodes"],
        warned("NothingToFallBackTo", nothing_left)
    );
    assert_eq!(shown["people"][0]["hasNoRule"], json!(false));

    let address = json!({
        "projectId": PROJECT, "userId": BOB, "isVerified": true, "verificationCode": "123456",
        EMAIL.address_column: EMAIL.address,
    });
    written(&w.pool, EMAIL.table, address).await?;
    for (falls_back, ending, becomes, by) in [
        (
            false,
            "NoFallback",
            "and this project does not fall back to verified methods, so nothing is sent.",
            SMS,
        ),
        (
            true,
            "FallsBack",
            "so their other verified methods are used instead.",
            EMAIL,
        ),
    ] {
        fall_back(&w, falls_back).await?;
        let shown = preview(&w, to_them.clone()).await?;
        assert_eq!(shown["people"][0]["warningCodes"], warned(ending, becomes));
        assert_eq!(shown["people"][0]["methods"][0]["channel"], by.channel);
    }
    ask(&w, PAGE_PERSON, to_them).await?;
    assert_eq!(tried(&w, BOB).await?, [EMAIL.channel, SMS.channel]);
    Ok(())
}

/// The first names of whom a level of a policy pages, and through what.
fn reached(people: &Value) -> Vec<(&str, Option<&str>, Option<&Value>)> {
    people
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|person| {
            let first_name = person["userName"].as_str()?.split(' ').next()?;
            Some((
                first_name,
                person["reachedThrough"].as_str(),
                person.get("reachedThroughCode"),
            ))
        })
        .collect()
}

/// Everybody whom a policy's test pages is shown with why them, unless the level names them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whom_a_policys_test_pages_is_shown_with_what_they_are_reached_through() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let platform = [w.team("Platform", &[BOB]).await?];
    let rotation = [w.schedule("Weekdays", &[CAT, DAN]).await?];
    w.away(FAY, Some(ADA), Utc::now() + Duration::days(2))
        .await?;
    let level = Level {
        people: &[FAY],
        teams: &platform,
        schedules: &rotation,
        next_in: &rotation,
        minutes: 5,
    };
    let named = Level {
        people: &[BOB],
        ..Level::default()
    };
    let policy = w.policy_of("Payments", &[level, named]).await?;

    let shown = preview(&w, json!({ "onCallDutyPolicyId": policy })).await?;
    assert_eq!(
        reached(&shown["people"]),
        [
            (
                "Bob",
                Some("Team Platform"),
                Some(&json!({ "code": "Team", "name": "Platform" }))
            ),
            (
                "Ada",
                Some("Covering for Fay Wray"),
                Some(&json!({ "code": "CoveringFor", "name": "Fay Wray" })),
            ),
            (
                "Cat",
                Some("Schedule Weekdays"),
                Some(&json!({ "code": "Schedule", "name": "Weekdays" })),
            ),
            (
                "Dan",
                Some("Schedule Weekdays (next in rotation)"),
                Some(&json!({ "code": "ScheduleNextInRotation", "name": "Weekdays" })),
            ),
        ]
    );
    assert_eq!(shown["notPagedCodes"], json!([]));
    assert_eq!(shown["levelCount"], 2);
    // The second level starts two minutes after the first at the latest.
    let later = &shown["walkLevels"][0];
    assert_eq!(
        (&later["order"], &later["startsAfterMinutes"]),
        (&json!(2), &json!(2))
    );
    assert_eq!(reached(&later["people"]), [("Bob", None, None)]);

    ask(
        &w,
        "/on-call-test-page/page-policy",
        json!({ "onCallDutyPolicyId": policy }),
    )
    .await?;
    on_their_way::finish().await;
    let mut paged = w.mail.people();
    paged.sort();
    assert_eq!(paged, ["ada", "bob", "cat", "dan"]);
    Ok(())
}

/// Fay covers for Cat on Weekdays alone: a test names Fay for that schedule, and Cat for the level
/// that names her, as a page does (#16273).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cover_on_one_schedule_is_shown_for_that_schedule_alone() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let weekdays = [w.schedule("Weekdays", &[CAT, DAN]).await?];
    let until = Utc::now() + Duration::days(2);
    w.away_in(weekdays[0], CAT, Some(FAY), until).await?;
    let level = Level {
        people: &[CAT],
        schedules: &weekdays,
        minutes: 5,
        ..Level::default()
    };
    let policy = w.policy_of("Payments", &[level]).await?;

    let shown = preview(&w, json!({ "onCallDutyPolicyId": policy })).await?;
    let mut people = reached(&shown["people"]);
    people.sort_by_key(|(name, ..)| *name);
    let covering = json!({ "code": "CoveringFor", "name": "Cat Stevens" });
    assert_eq!(
        people,
        [
            ("Cat", None, None),
            ("Fay", Some("Covering for Cat Stevens"), Some(&covering)),
        ],
        "{shown}"
    );
    assert_eq!(shown["notPagedCodes"], json!([]));

    let test = json!({ "onCallDutyPolicyId": policy });
    ask(&w, "/on-call-test-page/page-policy", test).await?;
    on_their_way::finish().await;
    let mut paged = w.mail.people();
    paged.sort();
    assert_eq!(paged, ["cat", "fay"]);
    Ok(())
}

fn code_of(why: &Value) -> String {
    why["code"].to_string()
}

/// Each target of a level that reaches nobody is said with why, beside the people whom the level
/// pages: of the first level, and of one after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_target_that_reaches_nobody_is_said_with_why() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let iso = |at: DateTime<Utc>| at.to_rfc3339_opts(SecondsFormat::Millis, true);
    let begins = (Utc::now() + Duration::hours(3)).duration_trunc(Duration::minutes(1))?;
    let back = (Utc::now() + Duration::days(2)).duration_trunc(Duration::minutes(1))?;
    w.away(FAY, None, back).await?;
    let teams = [w.team("Nobody yet", &[]).await?];
    let empty = w.schedule("Empty", &[]).await?;
    let schedules = [empty, office_hours(&w, begins).await?];
    let level = Level {
        people: &[ADA, EVE, FAY],
        teams: &teams,
        schedules: &schedules,
        next_in: &[empty],
        minutes: 0,
    };
    let policy = w.policy_of("Payments", &[level, level]).await?;

    let mut expected = vec![
        json!({ "code": "TeamHasNoMembers", "teamName": "Nobody yet", "message": "Team Nobody yet has no members." }),
        json!({ "code": "NobodyOnCall", "scheduleName": "Empty", "message": "Nobody is on call in schedule Empty now." }),
        json!({ "code": "NobodyNextInRotation", "scheduleName": "Empty", "message": "Nobody is next in the rotation of schedule Empty." }),
        json!({
            "code": "OffHours", "scheduleName": "Office", "onCallHoursBeginAt": iso(begins),
            "message": format!(
                "Schedule Office is off hours until {}: nobody is meant to be on call in it now.",
                friendly_server_date(begins, "en")
            ),
        }),
        json!({
            "code": "AwayWithNobodyCovering", "userName": "Fay Wray", "awayUntil": iso(back),
            "message": format!(
                "Fay Wray is away until {}, with nobody covering.",
                friendly_server_date(back, "en")
            ),
        }),
        json!({ "code": "NotProjectMember", "userName": "Eve Curie", "message": "Eve Curie is not a member of this project." }),
    ];
    expected.sort_by_key(code_of);

    let shown = preview(&w, json!({ "onCallDutyPolicyId": policy })).await?;
    let later = &shown["walkLevels"][0];
    assert_eq!(
        (&later["order"], &later["startsAfterMinutes"]),
        (&json!(2), &json!(0))
    );
    for level in [&shown, later] {
        assert_eq!(reached(&level["people"]), [("Ada", None, None)]);
        let mut why = level["notPagedCodes"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let said: Vec<&Value> = why.iter().map(|why| &why["message"]).collect();
        assert_eq!(level["notPaged"], json!(said));
        why.sort_by_key(code_of);
        assert_eq!(why, expected);
    }

    // A level that names nobody at all says which one it is, and a policy without levels that.
    let unnamed = w
        .policy_of("Unnamed", &[Level::default(), Level::default()])
        .await?;
    let shown = preview(&w, json!({ "onCallDutyPolicyId": unnamed })).await?;
    assert_eq!(shown["people"], json!([]));
    assert_eq!(
        shown["notPagedCodes"],
        json!([{ "code": "LevelNamesNobody", "levelOrder": 1, "message": "The first escalation rule pages nobody yet. Add people, a team or a schedule to it." }])
    );
    assert_eq!(
        shown["walkLevels"][0]["notPagedCodes"],
        json!([{ "code": "LevelNamesNobody", "levelOrder": 2, "message": "Escalation rule 2 pages nobody yet. Add people, a team or a schedule to it." }])
    );
    let none = w.policy_of("None", &[]).await?;
    let shown = preview(&w, json!({ "onCallDutyPolicyId": none })).await?;
    assert_eq!(
        shown["notPagedCodes"],
        json!([{ "code": "PolicyHasNoLevels", "message": "This policy has no escalation rules yet, so a test pages nobody." }])
    );
    assert_eq!(
        (&shown["levelCount"], &shown["walkLevels"]),
        (&json!(0), &json!([]))
    );
    Ok(())
}

/// Whoever covers for somebody who is away is no member of the project any more: a page goes to
/// the person themselves, and the dialog says both.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cover_who_left_leaves_the_page_to_whom_they_covered_for() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    w.away(FAY, Some(EVE), Utc::now() + Duration::days(2))
        .await?;
    let policy = w.policy("Payments", &[(&[FAY], 5)]).await?;

    let shown = preview(&w, json!({ "onCallDutyPolicyId": policy })).await?;
    assert_eq!(reached(&shown["people"]), [("Fay", None, None)]);
    assert_eq!(
        shown["notPagedCodes"],
        json!([{ "code": "NotProjectMember", "userName": "Eve Curie", "message": "Eve Curie is not a member of this project." }])
    );

    ask(
        &w,
        "/on-call-test-page/page-policy",
        json!({ "onCallDutyPolicyId": policy }),
    )
    .await?;
    on_their_way::finish().await;
    assert_eq!(w.mail.people(), ["fay"]);
    Ok(())
}
