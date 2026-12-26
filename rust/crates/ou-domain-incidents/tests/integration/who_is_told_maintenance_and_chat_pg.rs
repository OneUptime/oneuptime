//! The maintenance and the chat rules on "When this goes down", asked over HTTP on PostgreSQL:
//! the events that cover the monitor and are not over, those in progress first, and every rule
//! that will post about what the monitor opens or about the change of its status.

use crate::on_call_world::{
    run_sql, signed_in, Kind, State, TestResult, ADA, BOB, CAT, DAN, PROJECT,
};
use crate::who_is_told_pg::{add_monitor, monitor_steps, object_id};
use crate::who_is_told_readers_pg::{opens, Site};
use axum::http::{Method, StatusCode};
use ou_ai::incidents_tool_reads::IncidentsToolReader;
use ou_domain_incidents::ai_tool_reads::IncidentsAiToolReader;
use serde_json::{json, Value};
use uuid::Uuid;

/// The project's states of maintenance events, in their order, and what marks OneUptime's own:
/// the project added the others.
const STATES: [(&str, Option<&str>); 7] = [
    ("Scheduled", Some("isScheduledState")),
    ("Confirmed", None),
    ("Ongoing", Some("isOngoingState")),
    ("Verifying", None),
    ("Ended", Some("isEndedState")),
    ("Reviewing", None),
    ("Completed", Some("isResolvedState")),
];

/// The project with the monitor "Shop", as somebody who owns the project sees its card.
struct Shop {
    site: Site,
    monitor: Uuid,
    reader: String,
}

/// The id of the state of maintenance events called `name`.
fn state(name: &str) -> TestResult<Uuid> {
    let place = STATES.iter().position(|(known, _)| *known == name);
    let place = u128::try_from(place.ok_or("no such state")?)?;
    Ok(Uuid::from_u128(
        0x7777_7777_7777_4777_8777_7777_7777_7700 + place,
    ))
}

impl Shop {
    /// The monitor opens `incident` and `alert`. `None` when there is no database to test on.
    async fn new(incident: Option<Value>, alert: Option<Value>) -> TestResult<Option<Self>> {
        let Some(site) = Site::new().await? else {
            return Ok(None);
        };
        for (order, (name, mark)) in STATES.into_iter().enumerate() {
            let id = state(name)?;
            let (column, is_marked) = mark.map_or_else(
                || (String::new(), ""),
                |column| (format!(r#", "{column}""#), ", TRUE"),
            );
            run_sql(
                &site.world.pool,
                format!(
                    r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId",
                           "name", "slug", "color", "order"{column})
                       VALUES ('{id}', 1, '{PROJECT}', '{name}', '{name}', '#3b82f6', {order}
                           {is_marked})"#
                ),
            )
            .await?;
        }
        let monitor = add_monitor(
            &site.world.pool,
            (PROJECT, site.offline),
            "Shop",
            "Website",
            false,
            monitor_steps(site.offline, incident, alert),
        )
        .await?;
        let reader = site.with(ADA, "ProjectOwner")?;
        Ok(Some(Self {
            site,
            monitor,
            reader,
        }))
    }

    /// An event of the monitor in the state `now`, which starts in `hours` and takes two.
    async fn event(&self, title: &str, now: &str, hours: i64) -> TestResult<Uuid> {
        let (event, state, monitor) = (Uuid::new_v4(), state(now)?, self.monitor);
        run_sql(
            &self.site.world.pool,
            format!(
                r#"INSERT INTO "ScheduledMaintenance" ("_id", "version", "projectId", "title",
                       "slug", "currentScheduledMaintenanceStateId", "startsAt", "endsAt")
                   VALUES ('{event}', 1, '{PROJECT}', '{title}', '{event}', '{state}',
                       now() + interval '{hours} hours', now() + interval '{} hours');
                   INSERT INTO "ScheduledMaintenanceMonitor" ("scheduledMaintenanceId", "monitorId")
                   VALUES ('{event}', '{monitor}');"#,
                hours + 2
            ),
        )
        .await?;
        Ok(event)
    }

    /// The maintenance on its card: each event's title, and whether it is in progress, which
    /// holds the alerts back.
    async fn windows(&self) -> TestResult<Vec<(String, bool)>> {
        let card = self.site.card(&self.reader, self.monitor).await?;
        let windows = card["maintenanceWindows"].as_array().ok_or("no windows")?;
        windows
            .iter()
            .map(|window| {
                let is_ongoing = window["isOngoing"].as_bool().ok_or("neither")?;
                assert_eq!(window["suppressesAlerts"], json!(is_ongoing), "{window}");
                let title = window["title"].as_str().ok_or("no title")?;
                Ok((title.to_string(), is_ongoing))
            })
            .collect()
    }
}

/// The events of `windows`, in order.
fn told(windows: &[(&str, bool)]) -> Vec<(String, bool)> {
    windows
        .iter()
        .map(|(title, is_ongoing)| ((*title).to_string(), *is_ongoing))
        .collect()
}

/// A monitor that has had many events is told of the one under way and of the next: on its card,
/// in the summary of its group and by OneUptime AI. The card takes a number of events, and those
/// that are over took all of it.
#[tokio::test]
async fn maintenance_under_way_is_told_however_many_events_are_over() -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::new(None, None).await?);
    for week in 1..=25 {
        let over = if week % 2 == 0 { "Ended" } else { "Completed" };
        shop.event(&format!("Week {week}"), over, -168 * week)
            .await?;
    }
    shop.event("Next week", "Scheduled", 167).await?;
    shop.event("Upgrade", "Ongoing", -1).await?;
    assert_eq!(
        shop.windows().await?,
        told(&[("Upgrade", true), ("Next week", false)])
    );

    let (group, monitor) = (Uuid::new_v4(), shop.monitor);
    run_sql(
        &shop.site.world.pool,
        format!(
            r#"INSERT INTO "MonitorGroup" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{group}', 1, '{PROJECT}', 'Sales', 'sales');
               INSERT INTO "MonitorGroupResource" ("version", "projectId", "monitorGroupId",
                   "monitorId")
               VALUES (1, '{PROJECT}', '{group}', '{monitor}');"#
        ),
    )
    .await?;
    let uri = format!("/who-is-told/monitor-group/{group}");
    let (status, summary) = shop.site.ask(&shop.reader, Method::GET, &uri, None).await?;
    assert_eq!(status, StatusCode::OK, "{summary}");
    assert_eq!(
        summary["monitors"][0]["hasOngoingMaintenance"], true,
        "{summary}"
    );
    let assistant = IncidentsAiToolReader::new(shop.site.world.state());
    let read = assistant
        .who_is_told(PROJECT, &signed_in(ADA), "Shop")
        .await?;
    assert!(
        read.text.contains(
            "Scheduled maintenance windows: \"Upgrade\" (ongoing, currently suppressing alerts), \"Next week\" (upcoming)"
        ),
        "{}",
        read.text
    );

    // Nor is it left out for many that nobody started.
    for day in 1..=25 {
        shop.event(&format!("Day {day}"), "Scheduled", -24 * day)
            .await?;
    }
    let windows = shop.windows().await?;
    assert_eq!(windows.len(), 20);
    assert_eq!(windows[..1], told(&[("Upgrade", true)]));
    assert!(windows[1..].iter().all(|(_, is_ongoing)| !is_ongoing));
    Ok(())
}

/// An event in a state that the project added is where that state stands in its list, as on the
/// event's own page.
#[tokio::test]
async fn an_event_in_a_state_the_project_added_is_where_that_state_stands() -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::new(None, None).await?);
    let event = shop.event("Upgrade", "Scheduled", -1).await?;
    for (now, shown) in [
        ("Scheduled", Some(false)),
        ("Confirmed", Some(false)),
        ("Ongoing", Some(true)),
        ("Verifying", Some(true)),
        ("Ended", None),
        ("Reviewing", None),
        ("Completed", None),
    ] {
        let state = state(now)?;
        run_sql(
            &shop.site.world.pool,
            format!(
                r#"UPDATE "ScheduledMaintenance" SET "currentScheduledMaintenanceStateId" = '{state}'
                   WHERE "_id" = '{event}'"#
            ),
        )
        .await?;
        let shown: Vec<_> = shown
            .map(|is_ongoing| ("Upgrade", is_ongoing))
            .into_iter()
            .collect();
        assert_eq!(shop.windows().await?, told(&shown), "{now}");
    }
    Ok(())
}

/// The names of a list of rules, in alphabetical order.
fn names(rules: &Value) -> Vec<&str> {
    let mut names: Vec<&str> = rules
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|rule| rule["name"].as_str())
        .collect();
    names.sort_unstable();
    names
}

/// A chat rule is on the card when it will post, whatever its conditions check: the description,
/// the state and the owners of what the monitor opens, and the owners of the monitor.
#[tokio::test]
async fn a_chat_rule_is_listed_by_the_description_the_state_and_the_owners() -> TestResult {
    let mut incident = opens(Kind::Incident, "down", "{{monitorName}} is down", &[]);
    incident["description"] = json!("Cards are refused.");
    incident["ownerUserIds"] = json!([object_id(BOB)]);
    let mut alert = opens(Kind::Alert, "slow", "{{monitorName}} is slow", &[]);
    alert["description"] = json!("It answers late.");
    alert["ownerUserIds"] = json!([object_id(CAT)]);
    let shop = ou_testkit::or_skip!(Shop::new(Some(incident), Some(alert)).await?);
    let (monitor, pool) = (shop.monitor, &shop.site.world.pool);
    let sales = shop.site.world.team("Sales", &[CAT]).await?;
    run_sql(
        pool,
        format!(
            r#"INSERT INTO "MonitorOwnerUser" ("version", "projectId", "monitorId", "userId")
               VALUES (1, '{PROJECT}', '{monitor}', '{DAN}');
               INSERT INTO "MonitorOwnerTeam" ("version", "projectId", "monitorId", "teamId")
               VALUES (1, '{PROJECT}', '{monitor}', '{sales}');"#
        ),
    )
    .await?;
    let first = |kind: Kind| json!([kind.state(State::Created)]);
    let resolved = |kind: Kind| json!([kind.state(State::Resolved)]);
    for (name, event_type, check_on, value) in [
        ("Cards", "Incident", "Description", json!("refused")),
        ("Lateness", "Incident", "Description", json!("late")),
        ("Opened", "Incident", "State", first(Kind::Incident)),
        ("Resolved", "Incident", "State", resolved(Kind::Incident)),
        ("Bob's", "Incident", "Owner", json!([BOB])),
        ("Cat's", "Incident", "Owner", json!([CAT])),
        ("Cards", "Alert", "Description", json!("refused")),
        ("Lateness", "Alert", "Description", json!("late")),
        ("Opened", "Alert", "State", first(Kind::Alert)),
        ("Resolved", "Alert", "State", resolved(Kind::Alert)),
        ("Bob's", "Alert", "Owner", json!([BOB])),
        ("Cat's", "Alert", "Owner", json!([CAT])),
        ("Ada's", "Monitor", "Owner", json!([ADA])),
        ("Dan's", "Monitor", "Owner", json!([DAN])),
        ("Sales", "Monitor", "Owner", json!([sales])),
    ] {
        let condition = if check_on == "Description" {
            "Contains"
        } else {
            "Contains Any"
        };
        sqlx::query(
            r#"INSERT INTO "WorkspaceNotificationRule" ("version", "projectId", "name",
                   "eventType", "workspaceType", "notificationRule")
               VALUES (1, $1, $2, $3, 'Slack', $4)"#,
        )
        .bind(PROJECT)
        .bind(name)
        .bind(event_type)
        .bind(json!({
            "shouldPostToExistingChannel": true, "existingChannelNames": "ops",
            "filterCondition": "All",
            "filters": [{
                "checkOn": format!("{event_type} {check_on}"),
                "conditionType": condition, "value": value,
            }],
        }))
        .execute(pool)
        .await?;
    }
    let card = shop.site.card(&shop.reader, monitor).await?;
    let offline = &card["criteria"][0];
    let [of_incident, of_alert] = [0, 1].map(|at| &offline["events"][at]["workspaceRules"]);
    assert_eq!(names(of_incident), ["Bob's", "Cards", "Opened"]);
    assert_eq!(names(of_alert), ["Cat's", "Lateness", "Opened"]);
    assert_eq!(names(&offline["statusWorkspaceRules"]), ["Dan's", "Sales"]);

    // Whoever makes a monitor will own it.
    let draft = json!({
        "monitorType": "Website",
        "name": "Draft",
        "monitorSteps": monitor_steps(shop.site.offline, None, None),
    });
    let (status, draft) = shop
        .site
        .ask(
            &shop.reader,
            Method::POST,
            "/who-is-told/draft",
            Some(draft),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{draft}");
    assert_eq!(
        names(&draft["criteria"][0]["statusWorkspaceRules"]),
        ["Ada's"]
    );
    Ok(())
}
