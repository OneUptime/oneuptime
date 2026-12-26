//! What people type to the bot in Microsoft Teams, and what they press on the cards it answers
//! with (#16932): the help, the forms that declare an incident and plan maintenance, an incident
//! by its number, who is on call, what is open, and the Home. Pages have tests of their own
//! (`teams_pages_pg`).

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::chat_pages_pg::until;
use crate::on_call_world::{
    Kind, OnCallWorld, Severity, State, TestResult, ADA, BOB, CAT, EVE, FAY, PROJECT,
};
use crate::slack_commands_pg::pick_it_again;
use crate::teams_world::{
    buttons, field, offers, picks, said, told, Place, Teams, GROUP_CHAT, OPS, ORGANIZATION,
    OWN_CHAT, PLATFORM, WAR_ROOM,
};

impl OnCallWorld {
    /// Ada opened a record called `title`.
    pub(crate) async fn open_called(&self, kind: Kind, title: &str) -> TestResult<Uuid> {
        let record = json!({
            "projectId": PROJECT, "title": title,
            kind.severity_column(): kind.severity(Severity::Critical),
        });
        self.create_row(kind.table(), record).await
    }

    /// `channel`, as its workspace names it, is the one of the record.
    pub(crate) async fn give_channel(
        &self,
        kind: Kind,
        record: Uuid,
        channel: &Value,
    ) -> TestResult {
        let table = kind.table();
        let update = format!(
            r#"UPDATE "{table}" SET "postUpdatesToWorkspaceChannels" = $2 WHERE "_id" = $1"#
        );
        sqlx::query(sqlx::AssertSqlSafe(update))
            .bind(record)
            .bind(json!([channel]))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The states every project has for maintenance.
    pub(crate) async fn maintenance_states(&self) -> TestResult {
        for (order, name, is) in [
            (1, "Scheduled", "isScheduledState"),
            (2, "Ongoing", "isOngoingState"),
            (3, "Ended", "isEndedState"),
            (4, "Completed", "isResolvedState"),
        ] {
            let state = json!({
                "projectId": PROJECT, "name": name, "order": order, "color": "#dc2626", is: true,
            });
            self.create_row("ScheduledMaintenanceState", state).await?;
        }
        Ok(())
    }
}

/// `place` as a record keeps the channel it posts to.
pub(crate) fn channel_of(place: Place) -> Value {
    json!({
        "id": place.id(), "name": "its-channel", "teamId": PLATFORM,
        "workspaceType": "MicrosoftTeams",
    })
}

/// A moment as a card writes one, for Teams to show on each reader's clock.
fn shown_at(at: DateTime<Utc>) -> String {
    let at = at.to_rfc3339_opts(SecondsFormat::Secs, true);
    format!("{{{{DATE({at}, SHORT)}}}} at {{{{TIME({at})}}}}")
}

/// The help is there for everybody, also in an organization that is not connected yet, and says
/// how to go on.
#[tokio::test]
async fn everybody_gets_the_help() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    // Fay's account is not connected.
    for typed in ["", "help", "HELP?", "ask"] {
        let card = teams.ask(FAY, OPS, typed).await?;
        let help = told(&card);
        for line in [
            "👋 Here's what I can do. In a channel or a group chat, mention @OneUptime first.",
            "- incident [title or number]: declare an incident, or act on one by its number",
            "- page [who] [message]: page a person, a team or whoever is on call",
            "- show active incidents, show active alerts: list what is open right now",
        ] {
            assert!(help.lines().any(|said| said == line), "{line}\n{help}");
        }
        assert_eq!(buttons(&card), ["Learn more", "Open OneUptime"]);
    }

    let from_elsewhere = |typed: &str| {
        let mut message = teams.message(FAY, GROUP_CHAT, typed, &[]);
        let organization = json!(ORGANIZATION.replace('1', "9"));
        message["conversation"]["tenantId"] = organization.clone();
        message["channelData"]["tenant"]["id"] = organization;
        message
    };
    teams.deliver(&from_elsewhere("help")).await?;
    teams.deliver(&from_elsewhere("oncall")).await?;
    let cards = teams.microsoft.cards_in(GROUP_CHAT);
    let [help, refused] = &cards[..] else {
        return Err(format!("{cards:?}").into());
    };
    assert_eq!(
        told(help).lines().last(),
        Some("To get started, a Project Admin connects your organization in OneUptime, under Project Settings → Workspace → Microsoft Teams. Then everyone connects their own Microsoft Teams account the first time they use a command.")
    );
    assert_eq!(buttons(help), ["Get started", "Sign up"]);
    assert!(
        told(refused).starts_with("Sorry, I couldn't find your project configuration."),
        "{refused}"
    );
    Ok(())
}

/// A misspelt command is answered with the command, and not sent to AI.
#[tokio::test]
async fn a_misspelt_command_is_answered_with_the_command() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let card = teams.ask(FAY, OPS, "incidnet Checkout is down").await?;
    assert_eq!(
        told(&card),
        "🤔 incidnet is not a command. Did you mean incident Checkout is down? To ask OneUptime AI instead, start with ask."
    );
    Ok(())
}

/// `incident` with a title opens the card that declares one. Sent, it is declared as whoever
/// sent it, its policies page, and the card is gone.
#[tokio::test]
async fn an_incident_is_declared_from_the_card() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    let policy = w.policy("Primary", &[(&[BOB], 5)]).await?;
    let service = json!({ "projectId": PROJECT, "name": "payments" });
    let service = w.create_row("Service", service).await?;

    let form = teams
        .ask(ADA, OPS, "create incident   Checkout is  down")
        .await?;
    assert_eq!(
        field(&form, "incidentTitle").map(|title| title["value"].clone()),
        Some(json!("Checkout is down"))
    );
    assert_eq!(offers(&form, "incidentSeverity"), ["Critical", "Low"]);
    assert_eq!(offers(&form, "onCallDutyPolicies"), ["Primary"]);
    assert_eq!(buttons(&form), ["Create Incident"]);

    // Without all it asks for nothing is declared, and the card stays.
    let create = "Create Incident";
    let without = json!({ "incidentTitle": "Checkout is down" });
    teams.press(ADA, OPS, &form, (create, without)).await?;
    let shown = teams.microsoft.said_in(OPS);
    let refused =
        "Unable to create incident: missing required fields (title, description, or severity).";
    assert!(shown.len() == 2 && shown[1].ends_with(refused), "{shown:?}");
    assert_eq!(w.count("Incident").await?, 0);

    let sent = json!({
        "incidentTitle": "Checkout is down",
        "incidentDescription": "Nobody can pay.",
        "incidentSeverity": Kind::Incident.severity(Severity::Low),
        "affectedResources": format!("Service:{service}"),
        "notifyStatusPageSubscribers": "false",
        "onCallDutyPolicies": policy,
    });
    teams.press(ADA, OPS, &form, (create, sent)).await?;
    let (incident, description, severity, by): (Uuid, String, Uuid, Option<Uuid>) = sqlx::query_as(
        r#"SELECT "_id", "description", "incidentSeverityId", "createdByUserId"
               FROM "Incident" WHERE "title" = 'Checkout is down'"#,
    )
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(description, "Nobody can pay.");
    assert_eq!(severity, Kind::Incident.severity(Severity::Low));
    assert_eq!(by, Some(ADA));
    assert_eq!(w.paged(Kind::Incident, incident, 1).await?, ["Bob"]);

    let cards = teams.microsoft.cards_in(OPS);
    let told: Vec<String> = cards.iter().map(told).collect();
    let created =
        "✅ Incident #1 created successfully. View incident\n\nLinked to payments (Service).";
    assert!(
        told.iter().any(|told| told.starts_with(created)),
        "{told:?}"
    );
    assert!(
        cards
            .iter()
            .all(|card| field(card, "incidentTitle").is_none()),
        "{told:?}"
    );
    Ok(())
}

/// Who may not declare an incident gets no form. A product the server is without says so.
#[tokio::test]
async fn who_may_not_declare_an_incident_is_told() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    w.team("Guests", &[EVE]).await?;
    teams.connect(EVE).await?;
    let refused = teams.ask(EVE, OPS, "incident Checkout is down").await?;
    assert!(
        told(&refused).starts_with("You do not have permission to declare an incident."),
        "{refused}"
    );
    let refused = teams.ask(EVE, OPS, "maintenance Upgrade").await?;
    assert!(
        told(&refused).starts_with("You do not have permission to create a maintenance event."),
        "{refused}"
    );
    assert_eq!(w.count("Incident").await?, 0);
    Ok(())
}

/// In an alert's own channel an incident is declared from the alert, and is linked to it.
#[tokio::test]
async fn an_incident_declared_in_an_alerts_channel_is_linked_to_it() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    let alert = w.open_called(Kind::Alert, "Disk is full").await?;
    w.give_channel(Kind::Alert, alert, &channel_of(WAR_ROOM))
        .await?;

    let form = teams.ask(ADA, WAR_ROOM, "incident").await?;
    let says = said(&form);
    assert!(
        says.contains("This incident will be linked to Alert #1."),
        "{says}"
    );
    assert_eq!(
        field(&form, "incidentTitle").map(|title| title["value"].clone()),
        Some(json!("Disk is full"))
    );
    let sent = json!({
        "incidentTitle": "Disk is full",
        "incidentDescription": "No order is saved.",
        "incidentSeverity": Kind::Incident.severity(Severity::Critical),
    });
    let create = "Create Incident";
    teams.press(ADA, WAR_ROOM, &form, (create, sent)).await?;
    let linked: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT link."alertId", incident."title" FROM "IncidentAlert" link
           JOIN "Incident" incident ON incident."_id" = link."incidentId""#,
    )
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(linked, [(alert, "Disk is full".to_string())]);
    let shown = teams.microsoft.said_in(WAR_ROOM);
    assert!(
        shown
            .iter()
            .any(|said| said.contains("Linked to Alert #1.")),
        "{shown:?}"
    );
    Ok(())
}

/// `incident` with a number shows that incident with its buttons, and alone the one whose
/// channel it is typed in.
#[tokio::test]
async fn an_incident_is_shown_by_its_number_and_in_its_channel() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    let incident = w.open(Kind::Incident, Severity::Critical, &[]).await?;
    w.give_channel(Kind::Incident, incident, &channel_of(WAR_ROOM))
        .await?;

    let named = "🚨 #1 · Checkout down\n\nSeverity: Critical · State: Created · Declared {{DATE(";
    let mut card = Value::Null;
    for typed in ["incident 1", "Incident: #1"] {
        card = teams.ask(ADA, OPS, typed).await?;
        assert!(told(&card).starts_with(named), "{typed} {card}");
        assert_eq!(
            buttons(&card),
            [
                "👀 Acknowledge Incident",
                "✅ Resolve Incident",
                "📄 Add Note",
                "🔗 View Incident",
                "⚠️ Change Severity",
                "➡️ Change Incident State",
                "👤 Assign Role",
                "📟 Page Someone",
                "📝 Edit Custom Fields",
            ]
        );
    }
    let here = teams.ask(ADA, WAR_ROOM, "incident").await?;
    let here = told(&here);
    assert!(here.starts_with(named), "{here}");
    assert!(
        here.ends_with("To declare a new incident instead, type incident followed by its title."),
        "{here}"
    );

    // Its buttons act, as whoever presses them.
    let acknowledge = "👀 Acknowledge Incident";
    teams
        .press(BOB, OPS, &card, (acknowledge, json!({})))
        .await?;
    let moved: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "incidentStateId", "createdByUserId" FROM "IncidentStateTimeline"
           WHERE "incidentId" = $1 ORDER BY "startsAt""#,
    )
    .bind(incident)
    .fetch_all(&w.pool)
    .await?;
    let acknowledged = Kind::Incident.state(State::Acknowledged);
    assert_eq!(moved.last(), Some(&(acknowledged, Some(BOB))), "{moved:?}");

    // Of a number there is none, a title is made of anything else.
    let none = teams.ask(ADA, OPS, "incident 99").await?;
    assert_eq!(
        told(&none),
        "🔍 There is no incident 99 in this project, or you do not have access to it. To declare a new incident, type incident followed by its title."
    );
    let form = teams.ask(ADA, OPS, "incident IPv6").await?;
    assert_eq!(
        field(&form, "incidentTitle").map(|title| title["value"].clone()),
        Some(json!("IPv6"))
    );
    // Who may not read it learns nothing of it.
    w.team("Guests", &[EVE]).await?;
    teams.connect(EVE).await?;
    let none = teams.ask(EVE, OPS, "incident 1").await?;
    assert!(
        told(&none).starts_with("🔍 There is no incident 1 in this project, or you do not"),
        "{none}"
    );
    Ok(())
}

/// `maintenance` opens the card that plans an event, its times in the zone of whoever asked.
/// Sent, the event is there and the card is gone.
#[tokio::test]
async fn maintenance_is_planned_from_the_card() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    w.maintenance_states().await?;
    let mut message = teams.message(ADA, OPS, "maintenance Database upgrade", &[]);
    message["localTimezone"] = json!("Asia/Kolkata");
    teams.deliver(&message).await?;
    let form = teams.form_with(OPS, "scheduledMaintenanceTitle")?;
    assert_eq!(
        field(&form, "scheduledMaintenanceTitle").map(|title| title["value"].clone()),
        Some(json!("Database upgrade"))
    );
    assert!(
        said(&form).contains("Start and end times are in Asia/Kolkata."),
        "{form}"
    );

    let day = |days: i64| (Utc::now() + Duration::days(days)).format("%Y-%m-%d");
    let sent = |starts: String, ends: String, description: &str| {
        json!({
            "scheduledMaintenanceTitle": "Database upgrade",
            "scheduledMaintenanceDescription": description,
            "startDate": starts, "startTime": "10:00", "endDate": ends, "endTime": "12:30",
        })
    };
    let create = "Create Maintenance Event";
    let (last_week, next_week) = (day(-7).to_string(), day(7).to_string());
    for (fields, why) in [
        (
            sent(next_week.clone(), next_week.clone(), " "),
            "missing required fields (title, description, start date/time, or end date/time).",
        ),
        (
            sent(last_week.clone(), next_week.clone(), "A new version."),
            "10:00 (Asia/Kolkata)) is in the past.",
        ),
        (
            sent(next_week.clone(), last_week, "A new version."),
            "10:00 (Asia/Kolkata)).",
        ),
    ] {
        teams.press(ADA, OPS, &form, (create, fields)).await?;
        let shown = teams.microsoft.said_in(OPS);
        let told = shown.last().ok_or("no answer")?;
        assert!(
            told.contains("Unable to create scheduled maintenance: ") && told.ends_with(why),
            "{told}"
        );
    }
    assert_eq!(w.count("ScheduledMaintenance").await?, 0);

    let fields = sent(next_week.clone(), next_week, "A new version.");
    teams.press(ADA, OPS, &form, (create, fields)).await?;
    let (starts_at, ends_at, by): (DateTime<Utc>, DateTime<Utc>, Option<Uuid>) = sqlx::query_as(
        r#"SELECT "startsAt", "endsAt", "createdByUserId" FROM "ScheduledMaintenance"
           WHERE "title" = 'Database upgrade'"#,
    )
    .fetch_one(&w.pool)
    .await?;
    // India is five and a half hours ahead of UTC.
    assert_eq!(starts_at.format("%H:%M").to_string(), "04:30");
    assert_eq!(ends_at - starts_at, Duration::minutes(150));
    assert_eq!(by, Some(ADA));

    let cards = teams.microsoft.cards_in(OPS);
    let answer = cards.last().ok_or("no answer")?;
    assert_eq!(
        told(answer),
        format!(
            "✅ Maintenance Event #1 created successfully. View maintenance event\n\nStarts: {}\n\nEnds: {}",
            shown_at(starts_at),
            shown_at(ends_at)
        )
    );
    assert!(teams.form_with(OPS, "scheduledMaintenanceTitle").is_err());

    let coming_up = teams.ask(ADA, OPS, "show scheduled maintenance").await?;
    let coming_up = told(&coming_up);
    let line = format!(
        "- #1 Database upgrade · from {} to {}",
        shown_at(starts_at),
        shown_at(ends_at)
    );
    assert!(
        coming_up.starts_with("🛠️ Scheduled maintenance coming up\n")
            && coming_up.lines().any(|said| said == line),
        "{coming_up}"
    );
    let in_progress = teams.ask(ADA, OPS, "ongoing maintenance").await?;
    assert_eq!(told(&in_progress), "🔧 No maintenance in progress.");
    Ok(())
}

/// What a card lists can be deleted before the card is sent. Whoever sent it is asked to pick
/// again, and reads no id of what is gone (#18692).
#[tokio::test]
async fn a_card_with_a_monitor_that_is_gone_asks_to_pick_again() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    w.maintenance_states().await?;
    let [monitor, ..] = w.monitor_status_and_label().await?;
    let incident = teams.ask(ADA, OPS, "incident Checkout is down").await?;
    let event = teams.ask(ADA, OPS, "maintenance Database upgrade").await?;
    w.delete_monitor(monitor).await?;

    let next_week = (Utc::now() + Duration::days(7)).format("%Y-%m-%d");
    let next_week = next_week.to_string();
    let monitors = |card: &Value, list: &str| picks(card, list, &["Checkout API"]);
    let declared = json!({
        "incidentTitle": "Checkout is down",
        "incidentDescription": "Nobody can pay.",
        "incidentSeverity": Kind::Incident.severity(Severity::Low),
        "incidentMonitors": monitors(&incident, "incidentMonitors"),
    });
    let planned = json!({
        "scheduledMaintenanceTitle": "Database upgrade",
        "scheduledMaintenanceDescription": "A new version.",
        "startDate": next_week, "startTime": "10:00", "endDate": next_week, "endTime": "12:30",
        "scheduledMaintenanceMonitors": monitors(&event, "scheduledMaintenanceMonitors"),
    });
    for (card, button, fields, what) in [
        (
            incident,
            "Create Incident",
            declared,
            "declare the incident",
        ),
        (
            event,
            "Create Maintenance Event",
            planned,
            "create the maintenance event",
        ),
    ] {
        teams.press(ADA, OPS, &card, (button, fields)).await?;
        let cards = teams.microsoft.cards_in(OPS);
        let answer = cards.last().ok_or("no answer")?;
        assert_eq!(told(answer), pick_it_again(what));
    }
    assert_eq!(w.count("Incident").await?, 0);
    assert_eq!(w.count("ScheduledMaintenance").await?, 0);
    Ok(())
}

/// The lists name what is open, and who may not read it is told so.
#[tokio::test]
async fn what_is_open_is_listed() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    let none = teams.ask(ADA, OPS, "show active alerts").await?;
    assert_eq!(told(&none), "✅ No open alerts.");

    let resolved = w.open_called(Kind::Incident, "Search is slow").await?;
    let props = ou_db_pg::InteractionProps::root();
    w.move_to(Kind::Incident, resolved, State::Resolved, &props)
        .await?;
    w.open_called(Kind::Incident, "Checkout is *down*").await?;
    w.open_called(Kind::Alert, "Disk is full").await?;
    let incidents = teams.ask(ADA, OPS, "Show active incidents").await?;
    let incidents = told(&incidents);
    let [title, open, "", see_all] = incidents.lines().collect::<Vec<_>>()[..] else {
        return Err(incidents.into());
    };
    assert_eq!(title, "🚨 Open incidents");
    assert!(
        open.starts_with("- #2 Checkout is down · Critical · Created · since {{DATE("),
        "{open}"
    );
    assert_eq!(see_all, "See every open incident in OneUptime");
    let alerts = teams.ask(ADA, OPS, "active alerts").await?;
    let alerts = told(&alerts);
    assert!(
        alerts.starts_with("⚠️ Open alerts\n- #1 Disk is full · Critical · Created · since "),
        "{alerts}"
    );

    w.team("Guests", &[EVE]).await?;
    teams.connect(EVE).await?;
    let refused = teams.ask(EVE, OPS, "active alerts").await?;
    assert_eq!(
        told(&refused),
        "You do not have permission to see the alerts in this project. Ask a Project Admin for access to them."
    );
    Ok(())
}

#[tokio::test]
async fn a_product_that_is_switched_off_says_so() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::on_a_server_with("incidents", None).await?);
    for (typed, product) in [
        ("oncall", "On-Call"),
        ("page", "On-Call"),
        ("maintenance", "Scheduled Maintenance"),
        ("show active alerts", "Alerts"),
    ] {
        let card = teams.ask(ADA, OPS, typed).await?;
        let off = format!("{product} is switched off on this server. A server admin can switch");
        assert!(told(&card).starts_with(&off), "{typed}: {card}");
    }
    let card = teams.ask(ADA, OPS, "show active incidents").await?;
    assert_eq!(told(&card), "✅ No open incidents.");
    Ok(())
}

/// `oncall` names who is on call in each schedule, and tells whoever asks that it is them.
#[tokio::test]
async fn who_is_on_call_is_told() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    let none = teams.ask(ADA, OPS, "oncall").await?;
    assert_eq!(
        told(&none),
        "👥 No on-call schedules yet. Add one in OneUptime under On-Call → On-Call Schedules."
    );
    w.on_call_now("Nightly", BOB).await?;
    w.schedule("Weekend", &[]).await?;
    let see_all = "\n\nOpen the on-call schedules in OneUptime";
    for (person, typed, name) in [
        (ADA, "on call?", "Bob Kahn"),
        (BOB, "On-Call", "Bob Kahn (you)"),
    ] {
        let card = teams.ask(person, OPS, typed).await?;
        assert_eq!(
            told(&card),
            format!("👥 On call now\n- Nightly: {name}.\n- Weekend: nobody right now.{see_all}")
        );
    }
    Ok(())
}

/// The Home shows what concerns whoever asks. Its buttons do what the commands do, and it is
/// drawn again in its place.
#[tokio::test]
async fn the_home_shows_what_is_open_and_acts() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    let home = teams.ask(ADA, OWN_CHAT, "home").await?;
    let blocks = said(&home);
    let blocks: Vec<&str> = blocks.split("\n\n").collect();
    assert_eq!(
        blocks[..6],
        [
            "👋 Hi Ada",
            "Here's what is happening in Acme.",
            "📟 Your on-call",
            "⚪ You're not on call right now, and no shift of yours is coming up.",
            "✅ No open incidents.",
            "✅ No open alerts.",
        ]
    );
    assert_eq!(
        buttons(&home),
        [
            "🚨 Declare incident",
            "📟 Page someone",
            "👥 Who's on call",
            "🔄 Refresh"
        ]
    );
    assert_eq!(home["msteams"]["width"], "Full");

    w.open(Kind::Incident, Severity::Low, &[]).await?;
    w.on_call_now("Nightly", ADA).await?;
    teams
        .press(ADA, OWN_CHAT, &home, ("🔄 Refresh", json!({})))
        .await?;
    let cards = teams.microsoft.cards_in(OWN_CHAT);
    let [home] = &cards[..] else {
        return Err(format!("{cards:?}").into());
    };
    let shows = said(home);
    assert!(shows.contains("🟢 You're on call in Nightly."), "{shows}");
    assert!(
        shows.contains("🚨 Open incidents\n\n- #1 Checkout down · Low · Created · since "),
        "{shows}"
    );

    for (button, asks_for) in [
        ("🚨 Declare incident", "incidentTitle"),
        ("📟 Page someone", "pageTargets"),
    ] {
        teams
            .press(ADA, OWN_CHAT, home, (button, json!({})))
            .await?;
        teams.form_with(OWN_CHAT, asks_for)?;
    }
    teams
        .press(ADA, OWN_CHAT, home, ("👥 Who's on call", json!({})))
        .await?;
    let shown = teams.microsoft.said_in(OWN_CHAT);
    let on_call = "👥 On call now\n- Nightly: Ada Lovelace (you).";
    assert!(shown.iter().any(|said| said.contains(on_call)), "{shown:?}");
    Ok(())
}

/// The buttons of the cards OneUptime 18 posted still open the forms.
#[tokio::test]
async fn the_buttons_of_older_cards_open_the_forms() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    for (action, asks_for) in [
        ("CreateIncident", "incidentTitle"),
        ("CreateMaintenance", "scheduledMaintenanceTitle"),
    ] {
        let mut pressed = teams.activity(ADA, OPS);
        pressed["value"] = json!({ "action": action });
        teams.deliver(&pressed).await?;
        teams.form_with(OPS, asks_for)?;
    }
    Ok(())
}

/// What somebody types into "Affected Resources" is searched as they may read it.
#[tokio::test]
async fn resources_are_found_while_somebody_types() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    let mut services = Vec::new();
    for name in ["payments", "search"] {
        let service = json!({ "projectId": PROJECT, "name": name });
        services.push(w.create_row("Service", service).await?);
    }
    let form = teams.ask(ADA, OPS, "incident").await?;
    let asks = field(&form, "affectedResources").ok_or("no such field")?;
    let dataset = asks["choices.data"]["dataset"].clone();
    let find = |person: Uuid, text: &str| {
        let mut search = teams.activity(person, OPS);
        search["type"] = json!("invoke");
        search["name"] = json!("application/search");
        search["value"] = json!({
            "queryText": text, "queryOptions": { "skip": 0, "top": 15 }, "dataset": dataset,
        });
        search
    };
    let found = teams.deliver(&find(ADA, "paym")).await?;
    let payments = json!({
        "title": "payments (Service)", "value": format!("Service:{}", services[0]),
    });
    assert_eq!(
        found,
        json!({
            "type": "application/vnd.microsoft.search.searchResponse",
            "value": { "results": [payments] },
        })
    );
    // Fay's account is not connected.
    let found = teams.deliver(&find(FAY, "paym")).await?;
    assert_eq!(found["value"]["results"], json!([]));
    Ok(())
}

/// Where somebody adds the app it says hello once: with their Home in their own chat with it, or
/// how to connect their account, and else with what it does there.
#[tokio::test]
async fn the_bot_says_hello_where_it_is_added() -> TestResult {
    const FAYS_CHAT: Place = Place::Chat("a:fay-and-the-bot", "personal");
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    for (person, place) in [(ADA, OWN_CHAT), (FAY, FAYS_CHAT), (ADA, OPS)] {
        let mut added = teams.activity(person, place);
        added["type"] = json!("conversationUpdate");
        added["membersAdded"] = json!([added["recipient"]]);
        teams.deliver(&added).await?;
        teams.deliver(&added).await?;
        assert_eq!(teams.microsoft.cards_in(place).len(), 1, "{place:?}");
    }
    let said = |place| teams.microsoft.said_in(place).concat();
    assert!(said(OWN_CHAT).starts_with("👋 Hi Ada\n\n"));
    let hello = said(FAYS_CHAT);
    assert!(
        hello.starts_with("👋 Welcome to OneUptime\n\n🔗 Connect your Microsoft Teams account to"),
        "{hello}"
    );
    let connect = &teams.microsoft.cards_in(FAYS_CHAT)[0];
    assert_eq!(buttons(connect), ["Connect Microsoft Teams account"]);
    let hello = said(OPS);
    assert!(
        hello.starts_with("👋 Hi, I'm OneUptime. @mention me with a question about your"),
        "{hello}"
    );
    let set_up = &teams.microsoft.cards_in(OPS)[0];
    assert_eq!(buttons(set_up), ["Set up notifications"]);
    Ok(())
}

/// Somebody whose account is not connected is asked to connect it by each command, and by the
/// first of their questions in a conversation.
#[tokio::test]
async fn who_is_not_connected_is_asked_to_connect() -> TestResult {
    let teams = &ou_testkit::or_skip!(Teams::new().await?);
    for _ in 0..2 {
        let asked = teams.ask(FAY, OPS, "oncall").await?;
        let connect = "🔗 Connect your Microsoft Teams account to see who is on call. ";
        assert!(told(&asked).starts_with(connect), "{asked}");
        assert!(told(&asked).ends_with("type oncall again."), "{asked}");
        assert_eq!(buttons(&asked), ["Connect Microsoft Teams account"]);
    }

    // A question is answered behind the request that brought it.
    let question = "why is checkout slow?";
    let ask = |person: Uuid| teams.message(person, GROUP_CHAT, question, &[]);
    let shown = |count: usize| {
        until("the answers", move || async move {
            let shown = teams.microsoft.said_in(GROUP_CHAT);
            Ok((shown.len() >= count).then_some(shown))
        })
    };
    teams.deliver(&ask(FAY)).await?;
    let asked = shown(1).await?;
    let connect = "🔗 Connect your Microsoft Teams account to ask OneUptime AI. ";
    assert!(asked[0].contains(connect), "{asked:?}");
    assert!(asked[0].ends_with("ask your question again."), "{asked:?}");
    teams.deliver(&ask(FAY)).await?;
    // Ada's is answered after it.
    teams.deliver(&ask(ADA)).await?;
    let asked = shown(2).await?;
    let prompts = asked.iter().filter(|said| said.contains(connect));
    assert_eq!(prompts.count(), 1, "{asked:?}");

    // Connected, whoever could not see it is answered.
    teams.connect(FAY).await?;
    teams.on_call.on_call_now("Nightly", CAT).await?;
    let on_call = teams.ask(FAY, OPS, "oncall").await?;
    assert!(
        told(&on_call).contains("Nightly: Cat Stevens."),
        "{on_call}"
    );
    Ok(())
}
