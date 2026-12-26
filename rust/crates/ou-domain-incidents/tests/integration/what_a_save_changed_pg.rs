//! A save does what it changes, whatever it sends: an owner who was taken off a record stays off,
//! only an open incident whose severity or labels are others has its rules run again (Node's
//! `IncidentRulesOnChange`), and a maintenance event's reminders and feed, and an episode's feed,
//! follow what is another than before (Node's `ScheduledMaintenanceService.onUpdateSuccess`).

use crate::grouping_rule_episodes_pg::execute;
use crate::incidents_rules_maintenance_pg::{
    insert_monitor, obj, on_a_deep_stack, owner_props, table, TestResult,
};
use crate::rule_entries_pg::{key_of, World, OWNER_TEAM};
use crate::rule_patterns_pg::row;
use chrono::{DateTime, Duration, FixedOffset, Utc};
use ou_db_pg::{DeleteBy, ListChange, UpdateBy};
use ou_model_hooks::DashboardUrl;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use uuid::Uuid;

const EVENT: &str = "ScheduledMaintenance";

/// The teams that own a record.
async fn owner_teams(w: &World, kind: &str, id: Uuid) -> TestResult<Vec<Uuid>> {
    let sql = format!(
        r#"SELECT "teamId" FROM "{kind}OwnerTeam" WHERE "{}Id" = $1 AND "deletedAt" IS NULL"#,
        key_of(kind)
    );
    let teams = sqlx::query_scalar(sqlx::AssertSqlSafe(sql)).bind(id);
    Ok(teams.fetch_all(&w.pool).await?)
}

/// Takes its team off a record, as somebody does on its Owners page.
async fn take_team_off(w: &World, kind: &str, id: Uuid) -> TestResult {
    assert_eq!(owner_teams(w, kind, id).await?, [w.ops], "{kind}");
    let mut query = obj(json!({}));
    query.insert(format!("{}Id", key_of(kind)), json!(id));
    let removal = DeleteBy::new(query, owner_props(w.p.user_a, w.p.project_id));
    let owners = table(&format!("{kind}OwnerTeam"))?;
    assert_eq!(w.service.delete_by(owners, removal).await?, 1, "{kind}");
    Ok(())
}

/// A record of a kind, with a label and, where it has one, a severity.
fn a_record(w: &World, kind: &str) -> Value {
    let mut record = json!({
        "projectId": w.p.project_id,
        "title": "The db is slow",
        "description": "p99 is up",
        "labels": [{ "_id": w.label }],
    });
    if let Some((column, severity)) = severity_of(w, kind) {
        record[column] = json!(severity);
    }
    if kind == EVENT {
        record["startsAt"] = json!(Utc::now() + Duration::hours(1));
        record["endsAt"] = json!(Utc::now() + Duration::hours(2));
    }
    record
}

fn severity_of(w: &World, kind: &str) -> Option<(&'static str, Uuid)> {
    match kind {
        "Incident" | "IncidentEpisode" => Some(("incidentSeverityId", w.p.sev_low)),
        "Alert" | "AlertEpisode" => Some(("alertSeverityId", w.p.alert_sev_low)),
        _ => None,
    }
}

#[test]
fn an_owner_who_was_taken_off_stays_off_pg() -> TestResult {
    on_a_deep_stack(an_owner_who_was_taken_off_stays_off)
}

async fn an_owner_who_was_taken_off_stays_off() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = World::new(pool).await?;
    let monitor = insert_monitor(&w.pool, w.p.project_id, "Orders db", w.p.mon_status_op).await?;
    for kind in [
        "Incident",
        "Alert",
        "IncidentEpisode",
        "AlertEpisode",
        EVENT,
    ] {
        w.rule(kind, OWNER_TEAM, "Ops looks after the db", w.ops, &[])
            .await?;
        let id = w.create(kind, a_record(&w, kind), json!({})).await?;
        take_team_off(&w, kind, id).await?;

        // The Edit form sends the title, the severity and the labels with every save.
        let mut same = json!({ "title": "The db is slower", "labels": [{ "_id": w.label }] });
        if let Some((column, severity)) = severity_of(&w, kind) {
            same[column] = json!(severity);
        }
        let mut saves = vec![same, json!({ "description": "p99 is up a lot" })];
        if ["Incident", EVENT].contains(&kind) {
            saves.push(json!({ "monitors": [{ "_id": monitor }] }));
        }
        if kind != "Incident" {
            // The rules of the others run when the record is made, and never again.
            saves.push(json!({ "labels": [] }));
        }
        for save in saves {
            w.update(kind, id, save.clone()).await?;
            assert!(owner_teams(&w, kind, id).await?.is_empty(), "{kind} {save}");
        }
    }
    Ok(())
}

#[test]
fn a_changed_severity_or_label_of_an_open_incident_runs_its_owner_rules_pg() -> TestResult {
    on_a_deep_stack(a_changed_severity_or_label_of_an_open_incident_runs_its_owner_rules)
}

async fn a_changed_severity_or_label_of_an_open_incident_runs_its_owner_rules() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = World::new(pool).await?;
    let kind = "Incident";
    w.rule(kind, OWNER_TEAM, "Ops looks after the db", w.ops, &[])
        .await?;
    let id = w.create(kind, a_record(&w, kind), json!({})).await?;
    let others = [
        json!({ "incidentSeverityId": w.p.sev_high }),
        json!({ "labels": [] }),
    ];
    for other in others {
        take_team_off(&w, kind, id).await?;
        w.update(kind, id, other.clone()).await?;
        assert_eq!(owner_teams(&w, kind, id).await?, [w.ops], "{other}");
    }

    take_team_off(&w, kind, id).await?;
    let resolved = json!({ "currentIncidentStateId": w.p.inc_resolved });
    w.update(kind, id, resolved).await?;
    // A rule the incident never had: resolved long ago, it gets no SLA for an edit either.
    let sla_rule = json!({ "isEnabled": true, "order": 1, "responseTimeInMinutes": 15 });
    row(&w.pool, "IncidentSlaRule", Some(&w.p.project_id), sla_rule).await?;
    for save in [
        json!({ "incidentSeverityId": w.p.sev_low, "labels": [{ "_id": w.label }] }),
        json!({ "title": "The db was slow" }),
    ] {
        w.update(kind, id, save.clone()).await?;
        assert!(owner_teams(&w, kind, id).await?.is_empty(), "{save}");
        let slas: i64 =
            sqlx::query_scalar(r#"SELECT COUNT(*) FROM "IncidentSla" WHERE "incidentId" = $1"#)
                .bind(id)
                .fetch_one(&w.pool)
                .await?;
        assert_eq!(slas, 0, "{save}");
    }
    Ok(())
}

/// A moment of `from_now`, to the second.
fn whole_seconds(from_now: Duration) -> DateTime<Utc> {
    let at = Utc::now() + from_now;
    DateTime::from_timestamp(at.timestamp(), 0).unwrap_or(at)
}

/// `at` as somebody in another time zone writes it.
fn in_another_zone(at: DateTime<Utc>) -> TestResult<String> {
    let zone = FixedOffset::east_opt(2 * 60 * 60).ok_or("no zone")?;
    Ok(at.with_timezone(&zone).to_rfc3339())
}

async fn next_reminder(w: &World, event: Uuid) -> TestResult<Option<DateTime<Utc>>> {
    let sql = r#"SELECT "nextReminderNotificationAt" FROM "ScheduledMaintenance" WHERE "_id" = $1"#;
    Ok(sqlx::query_scalar(sql)
        .bind(event)
        .fetch_one(&w.pool)
        .await?)
}

/// Has an event reminded of in ten minutes, and answers when that is.
async fn remind_soon(w: &World, event: Uuid) -> TestResult<Option<DateTime<Utc>>> {
    let at = whole_seconds(Duration::minutes(10));
    let sql =
        r#"UPDATE "ScheduledMaintenance" SET "nextReminderNotificationAt" = $2 WHERE "_id" = $1"#;
    sqlx::query(sql)
        .bind(event)
        .bind(at)
        .execute(&w.pool)
        .await?;
    Ok(Some(at))
}

/// Owners are reminded of an event every hour, once it has started or before too.
async fn remind_hourly(w: &World, while_scheduled: bool) -> TestResult {
    let rule = json!({
        "isEnabled": true, "order": 1, "reminderIntervalInMinutes": 60,
        "stopRemindersOnState": "Ended", "remindWhileScheduled": while_scheduled,
    });
    let project = Some(&w.p.project_id);
    row(&w.pool, "ScheduledMaintenanceReminderRule", project, rule).await?;
    Ok(())
}

/// Whether the reminder is an hour from now, as one that starts over is.
fn is_an_hour_from_now(at: Option<DateTime<Utc>>) -> bool {
    let from_now = at.map(|at| (at - Utc::now()).num_minutes());
    from_now.is_some_and(|minutes| (58..=60).contains(&minutes))
}

#[test]
fn a_save_of_a_maintenance_event_leaves_its_next_reminder_when_it_is_pg() -> TestResult {
    on_a_deep_stack(a_save_of_a_maintenance_event_leaves_its_next_reminder_when_it_is)
}

async fn a_save_of_a_maintenance_event_leaves_its_next_reminder_when_it_is() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = World::new(pool).await?;
    remind_hourly(&w, true).await?;
    let (start, end) = (
        whole_seconds(Duration::hours(1)),
        whole_seconds(Duration::hours(3)),
    );
    let mut event = a_record(&w, EVENT);
    event["startsAt"] = json!(start);
    event["endsAt"] = json!(end);
    let id = w.create(EVENT, event, json!({})).await?;
    let soon = remind_soon(&w, id).await?;

    // What the Edit form sends with every save, and the switch as it is.
    let mut form = json!({
        "title": "The db is moved",
        "startsAt": in_another_zone(start)?,
        "endsAt": in_another_zone(end)?,
        "labels": [{ "_id": w.label }],
        "statusPages": [],
        "enableReminders": true,
    });
    w.update(EVENT, id, form.clone()).await?;
    assert_eq!(next_reminder(&w, id).await?, soon);
    w.update(EVENT, id, json!({ "description": "Two steps" }))
        .await?;
    assert_eq!(next_reminder(&w, id).await?, soon);

    // Another label, and the switch: its rule is asked again, and counts from now.
    form["labels"] = json!([]);
    w.update(EVENT, id, form).await?;
    assert!(is_an_hour_from_now(next_reminder(&w, id).await?));
    for (is_on, expected) in [(false, false), (true, true)] {
        w.update(EVENT, id, json!({ "enableReminders": is_on }))
            .await?;
        let next = next_reminder(&w, id).await?;
        assert_eq!(is_an_hour_from_now(next), expected, "{next:?}");
        assert_eq!(next.is_some(), expected);
    }
    Ok(())
}

#[test]
fn a_moved_start_moves_the_first_reminder_of_a_rule_that_waits_for_it_pg() -> TestResult {
    on_a_deep_stack(a_moved_start_moves_the_first_reminder_of_a_rule_that_waits_for_it)
}

async fn a_moved_start_moves_the_first_reminder_of_a_rule_that_waits_for_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = World::new(pool).await?;
    remind_hourly(&w, false).await?;
    let starts = |from_now| json!({ "startsAt": whole_seconds(from_now) });
    let mut event = a_record(&w, EVENT);
    event["startsAt"] = json!(whole_seconds(Duration::hours(4)));
    event["endsAt"] = json!(whole_seconds(Duration::hours(6)));
    let id = w.create(EVENT, event, json!({})).await?;

    let earlier = whole_seconds(Duration::hours(2));
    w.update(EVENT, id, json!({ "startsAt": earlier })).await?;
    let an_hour_in = Some(earlier + Duration::hours(1));
    assert_eq!(next_reminder(&w, id).await?, an_hour_in);
    // It starts now: the reminder comes an hour from here, not when it would have.
    w.update(EVENT, id, starts(Duration::minutes(-1))).await?;
    assert!(is_an_hour_from_now(next_reminder(&w, id).await?));
    // It runs: when it started is put right, and the reminder stays when it is.
    let soon = remind_soon(&w, id).await?;
    w.update(EVENT, id, starts(Duration::minutes(-5))).await?;
    assert_eq!(next_reminder(&w, id).await?, soon);

    // A rule that reminds of an event before it starts counts nothing from the start.
    execute(
        &w.pool,
        r#"UPDATE "ScheduledMaintenanceReminderRule" SET "remindWhileScheduled" = TRUE"#,
    )
    .await?;
    w.update(EVENT, id, starts(Duration::hours(1))).await?;
    assert_eq!(next_reminder(&w, id).await?, soon);
    Ok(())
}

/// When subscribers are reminded of each event next.
async fn subscribers_reminded(
    w: &World,
    events: [Uuid; 3],
) -> TestResult<Vec<Option<DateTime<Utc>>>> {
    let sql = r#"SELECT "nextSubscriberNotificationBeforeTheEventAt" FROM "ScheduledMaintenance"
                 WHERE "_id" = ANY($1) ORDER BY array_position($1, "_id")"#;
    let reminded = sqlx::query_scalar(sql).bind(&events[..]);
    Ok(reminded.fetch_all(&w.pool).await?)
}

/// Reminders of an event so many hours before it starts.
fn hours_before(hours: &[i64]) -> Value {
    let each = hours.iter().map(|hours| {
        json!({ "_type": "Recurring", "value": {
            "intervalType": "Hour",
            "intervalCount": { "_type": "PositiveNumber", "value": hours },
        } })
    });
    Value::Array(each.collect())
}

#[test]
fn a_write_to_several_maintenance_events_gives_each_its_own_subscriber_reminder_pg() -> TestResult {
    on_a_deep_stack(a_write_to_several_maintenance_events_gives_each_its_own_subscriber_reminder)
}

/// Three events, of which the first has no reminder and the others have different ones (#17654).
async fn a_write_to_several_maintenance_events_gives_each_its_own_subscriber_reminder() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = World::new(pool).await?;
    let list = "sendSubscriberNotificationsOnBeforeTheEvent";
    let mut events = Vec::new();
    for reminders in [vec![], vec![1], vec![24, 2]] {
        let mut event = a_record(&w, EVENT);
        event["startsAt"] = json!(whole_seconds(Duration::hours(30)));
        event["endsAt"] = json!(whole_seconds(Duration::hours(200)));
        event[list] = hours_before(&reminders);
        events.push(w.create(EVENT, event, json!({})).await?);
    }
    let events: [Uuid; 3] = events.try_into().map_err(|_| "not three events")?;
    let write_to_all = async |data: Value| -> TestResult {
        let query = obj(json!({ "_id": { "_type": "Includes", "value": events } }));
        let props = owner_props(w.p.user_a, w.p.project_id);
        let update = UpdateBy::new(query, obj(data), props);
        assert_eq!(w.service.update_by(table(EVENT)?, update).await?, 3);
        Ok(())
    };

    // One write moves the start of all: each is reminded of by its own list.
    let start = whole_seconds(Duration::hours(72));
    write_to_all(json!({ "startsAt": start })).await?;
    let hours_before_start = |hours| Some(start - Duration::hours(hours));
    assert_eq!(
        subscribers_reminded(&w, events).await?,
        [None, hours_before_start(1), hours_before_start(24)]
    );

    // One write gives all the same list: each is reminded of by its own start.
    let mut expected = Vec::new();
    for (event, starts_in) in events.into_iter().zip([40, 50, 60]) {
        let start = whole_seconds(Duration::hours(starts_in));
        w.update(EVENT, event, json!({ "startsAt": start })).await?;
        expected.push(Some(start - Duration::hours(3)));
    }
    write_to_all(json!({ list: hours_before(&[3]) })).await?;
    assert_eq!(subscribers_reminded(&w, events).await?, expected);

    // And one that takes the list away leaves none.
    write_to_all(json!({ list: [] })).await?;
    let reminded = subscribers_reminded(&w, events).await?;
    assert!(reminded.iter().all(Option::is_none), "{reminded:?}");
    Ok(())
}

/// What an event's feed says of its saves since it was last read.
async fn saves_told(w: &World, event: Uuid) -> TestResult<Vec<String>> {
    let told: Vec<(String, Option<Uuid>)> = sqlx::query_as(
        r#"DELETE FROM "ScheduledMaintenanceFeed"
           WHERE "scheduledMaintenanceId" = $1
             AND "scheduledMaintenanceFeedEventType" = 'ScheduledMaintenanceUpdated'
           RETURNING "feedInfoInMarkdown", "userId""#,
    )
    .bind(event)
    .fetch_all(&w.pool)
    .await?;
    assert!(told.iter().all(|(_, user)| *user == Some(w.p.user_a)));
    Ok(told.into_iter().map(|(markdown, _)| markdown).collect())
}

#[test]
fn the_feed_of_a_maintenance_event_names_what_a_save_changed_pg() -> TestResult {
    on_a_deep_stack(the_feed_of_a_maintenance_event_names_what_a_save_changed)
}

async fn the_feed_of_a_maintenance_event_names_what_a_save_changed() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = World::new(pool).await?;
    let project = Some(&w.p.project_id);
    let page = row(&w.pool, "StatusPage", project, json!({ "name": "Public" })).await?;
    let host = json!({ "name": "web-01", "hostIdentifier": "web-01" });
    let host = row(&w.pool, "Host", project, host).await?;
    let monitor = insert_monitor(&w.pool, w.p.project_id, "Orders", w.p.mon_status_op).await?;
    let link = |page: &str, id: Uuid| {
        DashboardUrl::default().add_route(&format!("/{}/{page}/{id}", w.p.project_id))
    };
    let (host_link, monitor_link) = (link("host", host), link("monitors", monitor));
    let before = |interval: &str, count: i64| {
        json!({ "_type": "Recurring", "value": {
            "intervalType": interval,
            "intervalCount": { "_type": "PositiveNumber", "value": count },
        } })
    };
    let reminders = "sendSubscriberNotificationsOnBeforeTheEvent";
    let mut event = json!({
        "projectId": w.p.project_id,
        "title": "Database upgrade",
        "startsAt": "2031-03-01T14:00:00.000Z",
        "endsAt": "2031-03-01T16:00:00.000Z",
        "labels": [{ "_id": w.label }],
    });
    event[reminders] = json!([before("Hour", 2), before("Day", 1)]);
    let id = w.create(EVENT, event, json!({})).await?;

    // The Edit form sends all it shows: what the event holds already is no news.
    let mut form = json!({
        "title": "Database upgrade ",
        "startsAt": "2031-03-01T16:00:00+02:00",
        "endsAt": "2031-03-01T16:00:00Z",
        "labels": [{ "_id": w.label }],
        "statusPages": [],
        "monitors": [],
    });
    form[reminders] = json!([before("Day", 1), before("Hour", 2)]);
    w.update(EVENT, id, form.clone()).await?;
    assert!(saves_told(&w, id).await?.is_empty());

    form["statusPages"] = json!([{ "_id": page }]);
    w.update(EVENT, id, form).await?;
    let opening = "**Scheduled Maintenance was updated.**";
    let pages = format!("{opening}\n\n**Shown on Status Pages**:\n\n- Public");
    assert_eq!(saves_told(&w, id).await?, [pages]);

    let mut more = json!({
        "title": "Database *move*",
        "description": "Two *steps*",
        "startsAt": "2031-03-01T15:00:00Z",
        "endsAt": "2031-03-01T17:30:00Z",
        "labels": [],
        "hosts": [{ "_id": host }],
        "monitors": [{ "_id": monitor }],
    });
    more[reminders] = json!([before("Week", 1), before("Hour", 3)]);
    w.update(EVENT, id, more).await?;
    let said = format!(
        "{opening}\n\n**Title**:\n\nDatabase \\*move\\*\
         \n\n**Starts At**:\n\nMar 1, 2031, 3:00 PM UTC\
         \n\n**Ends At**:\n\nMar 1, 2031, 5:30 PM UTC\
         \n\n**Scheduled Maintenance Description**:\n\nTwo *steps*\
         \n\n**Notify Subscribers Before Event Starts**:\n\n- 1 Week\n- 3 Hours\
         \n\n**🏷️ Labels**:\n\n- All labels removed.\
         \n\n**Resources Affected**:\n\n- [Orders]({monitor_link})\n- [Host web-01]({host_link})\
         \n\n**🌎 Monitors Added**:\n\n- [Orders]({monitor_link})"
    );
    assert_eq!(saves_told(&w, id).await?, [said]);

    let less = json!({ "statusPages": [], "hosts": [], "monitors": [], reminders: [] });
    w.update(EVENT, id, less).await?;
    let said = format!(
        "{opening}\n\n**Notify Subscribers Before Event Starts**:\n\nNo reminders before the event.\
         \n\n**Shown on Status Pages**:\n\n- Not shown on any status page.\
         \n\n**Resources Affected**:\n\nNo other affected resources.\
         \n\n**🗑️ Monitors Removed**:\n\n- [Orders]({monitor_link})"
    );
    assert_eq!(saves_told(&w, id).await?, [said]);

    // One entry put on a list, as the API's addToList does.
    let props = owner_props(w.p.user_a, w.p.project_id);
    let mut added = UpdateBy::by_id(id, obj(json!({})), props);
    let label = ListChange {
        add: vec![w.label],
        remove: Vec::new(),
    };
    added.list_changes = Some(BTreeMap::from([("labels".to_string(), label)]));
    w.service.update_by(table(EVENT)?, added).await?;
    let said = format!("{opening}\n\n**🏷️ Labels**:\n\n- L");
    assert_eq!(saves_told(&w, id).await?, [said]);
    Ok(())
}

/// What an episode's feed says of its edits since it was last read, the oldest first: the type of
/// each entry, what it says and its color. One person made them all.
async fn edits_told(
    w: &World,
    kind: &str,
    episode: Uuid,
) -> TestResult<Vec<(String, String, String)>> {
    let key = key_of(kind);
    let sql = format!(
        r#"WITH new AS (
               DELETE FROM "{kind}Feed"
               WHERE "{key}Id" = $1
                 AND "{key}FeedEventType" IN ('EpisodeUpdated', 'SeverityChanged')
               RETURNING *)
           SELECT "{key}FeedEventType", "feedInfoInMarkdown", "displayColor", "userId"
           FROM new ORDER BY "createdAt""#
    );
    let told: Vec<(String, String, String, Option<Uuid>)> =
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(episode)
            .fetch_all(&w.pool)
            .await?;
    let by_one = told.iter().all(|(.., user)| *user == Some(w.p.user_a));
    assert!(by_one, "{told:?}");
    let told = told.into_iter();
    Ok(told.map(|(of, said, color, _)| (of, said, color)).collect())
}

#[test]
fn the_feed_of_an_episode_names_what_a_save_changed_pg() -> TestResult {
    on_a_deep_stack(the_feed_of_an_episode_names_what_a_save_changed)
}

async fn the_feed_of_an_episode_names_what_a_save_changed() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = World::new(pool).await?;
    let of_kinds = [
        ("Incident", "incidents", w.p.sev_high, ["Sev 3", "Sev 1"]),
        (
            "Alert",
            "alerts",
            w.p.alert_sev_high,
            ["Warning", "Critical"],
        ),
    ];
    for (member, page, severe, [minor_name, severe_name]) in of_kinds {
        let kind = &format!("{member}Episode");
        let (column, minor) = severity_of(&w, kind).ok_or("no severity")?;
        let id = w.create(kind, a_record(&w, kind), json!({})).await?;
        let link =
            DashboardUrl::default().add_route(&format!("/{}/{page}/episodes/{id}", w.p.project_id));
        let edited = |sections: &str| {
            let said = format!("✏️ Updated [Episode #1]({link}).{sections}");
            ("EpisodeUpdated".to_string(), said, "#6b7280".to_string())
        };
        let severity = |name: &str| {
            let said = format!("Episode severity changed to **{name}**");
            ("SeverityChanged".to_string(), said, "#f97316".to_string())
        };

        // The Edit form sends all it shows: what the episode holds already is no news.
        let mut form = json!({
            "title": "The db is slow ",
            "description": "p99 is up",
            "labels": [{ "_id": w.label }],
        });
        form[column] = json!(minor);
        w.update(kind, id, form.clone()).await?;
        assert!(edits_told(&w, kind, id).await?.is_empty(), "{kind}");

        form["title"] = json!("The db is *down*");
        w.update(kind, id, form.clone()).await?;
        let title = edited("\n\n**Title**:\n\nThe db is \\*down\\*");
        assert_eq!(edits_told(&w, kind, id).await?, [title]);

        form[column] = json!(severe);
        w.update(kind, id, form).await?;
        assert_eq!(edits_told(&w, kind, id).await?, [severity(severe_name)]);

        let mut more = json!({ "rootCause": "A **deploy**", "description": "", "labels": [] });
        more[column] = json!(minor);
        let mut said = "\n\n**📄 Root Cause**:\n\nA **deploy**\
             \n\n**Episode Description**:\n\nNo description provided."
            .to_string();
        if member == "Incident" {
            more["postmortemNote"] = json!("Roll back *faster*");
            said.push_str("\n\n**📘 Postmortem Note**:\n\nRoll back *faster*");
        }
        said.push_str("\n\n**🏷️ Labels**:\n\n- All labels removed.");
        said.push_str(&format!("\n\n**⚠️ Episode Severity**:\n\n{minor_name}"));
        w.update(kind, id, more).await?;
        assert_eq!(edits_told(&w, kind, id).await?, [edited(&said)]);

        // A more severe record that is added raises it, which the feed says once.
        let mut record = a_record(&w, member);
        record[column] = json!(severe);
        let record = w.create(member, record, json!({})).await?;
        let mut added = json!({ "projectId": w.p.project_id });
        added[format!("{}Id", key_of(kind))] = json!(id);
        added[format!("{}Id", key_of(member))] = json!(record);
        w.create(&format!("{kind}Member"), added, json!({})).await?;
        assert_eq!(edits_told(&w, kind, id).await?, [severity(severe_name)]);
    }
    Ok(())
}
