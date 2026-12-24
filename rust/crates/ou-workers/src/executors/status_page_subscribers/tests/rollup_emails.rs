//! What the email says that stands for many notifications: Node's own tests of it
//! (`EmailRollupRenderer.test.ts`), with the same notifications.

use super::super::rollup_email::{rollup_email, RollupItem, RollupLinks, MOST_LINES};
use super::subscribed::TestResult;
use super::*;
use ou_notifications::email_color::{
    contrast_ratio, parse_color, EMAIL_COLOR_SURFACE, EMAIL_COLOR_TEXT_CONTRAST,
};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::rollup_category::{rollup_category_label, ROLLUP_CATEGORY_ORDER};
use ou_notifications::telephony_config::{record_or_defer_owner_email, EmailRollupDecision};

const DASHBOARD: &str = "https://oneuptime.example.com/dashboard/p1";
const CREATED: &str = "Send incident created notification when I am the owner of the incident";
const STATE_CHANGED: &str =
    "Send incident state changed notification when I am the owner of the incident";

/// `seconds` after noon of 3 September 2026.
fn at(seconds: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_788_436_800 + seconds, 0).unwrap_or_default()
}

/// A new incident of which the dashboard's address is not known.
fn incident(seconds: i64, subject: &str) -> RollupItem {
    RollupItem {
        event_type: CREATED.to_owned(),
        category: "incidents".to_owned(),
        subject: subject.to_owned(),
        created_at: at(seconds),
        ..RollupItem::default()
    }
}

/// The notification of another kind, about what is at `path` in the dashboard.
fn on(path: &str, category: &str, item: RollupItem) -> RollupItem {
    RollupItem {
        category: category.to_owned(),
        link: Some(format!("{DASHBOARD}/{path}")),
        ..item
    }
}

/// The notification with a severity and a state; `""` for none.
fn with(severity: &str, state: &str, item: RollupItem) -> RollupItem {
    let given = |words: &str| Some(words.to_owned()).filter(|words| !words.is_empty());
    RollupItem {
        severity: given(severity),
        state: given(state),
        ..item
    }
}

fn painted(severity: &str, state: &str, item: RollupItem) -> RollupItem {
    RollupItem {
        severity_color: Some(severity.to_owned()),
        state_color: Some(state.to_owned()),
        ..item
    }
}

fn from_project(name: &str, items: &[RollupItem]) -> EmailEnvelope {
    let links = RollupLinks {
        project: format!("{DASHBOARD}/home"),
        preferences: format!("{DASHBOARD}/user-settings/email-preferences"),
    };
    let mut items = items.to_vec();
    items.sort_by_key(|item| item.created_at);
    rollup_email(name, &links, &items)
}

fn from_acme(items: &[RollupItem]) -> EmailEnvelope {
    from_project("Acme", items)
}

/// One field of every line.
fn column(email: &EmailEnvelope, field: &str) -> Vec<String> {
    let rows = email.vars["rows"].as_array().cloned().unwrap_or_default();
    rows.iter()
        .map(|row| row[field].as_str().unwrap_or("not a text").to_owned())
        .collect()
}

/// The lines by heading: `("Incidents", "2 updates", ["Checkout is down"])`.
fn sections(email: &EmailEnvelope) -> Vec<(String, String, Vec<String>)> {
    let mut sections: Vec<(String, String, Vec<String>)> = Vec::new();
    let starts = column(email, "isSectionStart");
    let labels = column(email, "sectionLabel");
    let counts = column(email, "sectionCount");
    let lines = starts.iter().zip(labels.into_iter().zip(counts));
    for ((is_start, (label, count)), title) in lines.zip(column(email, "title")) {
        match sections.last_mut() {
            Some((of, updates, titles)) if is_start == "false" => {
                assert_eq!((&label, &count), (&*of, &*updates));
                titles.push(title);
            }
            _ => sections.push((label, count, vec![title])),
        }
    }
    sections
}

fn html(email: &EmailEnvelope) -> TestResult<String> {
    let vars = Value::Object(email.vars.clone());
    Ok(render_email_template("NotificationRollup.hbs", &vars)?)
}

/// `rollup_emails.json` holds what Node's own `buildRollupEmail` makes of the same notifications:
/// the storm that `emails/notification-rollup.md` tells of, a single notification, and names,
/// colours and kinds of all sorts over two days.
#[test]
fn the_email_is_the_one_node_makes() -> TestResult {
    let made = include_str!("../../../../tests/fixtures/rollup_emails.json");
    let made: Vec<Value> = serde_json::from_str(made)?;
    assert_eq!(made.len(), 3);
    for one in made {
        let mut items = Vec::new();
        for item in one["items"].as_array().ok_or("notifications")? {
            let given = |name: &str| item[name].as_str().map(str::to_owned);
            items.push(RollupItem {
                event_type: given("event").ok_or("an event")?,
                category: given("category").ok_or("a category")?,
                subject: given("subject").ok_or("a subject")?,
                link: given("link"),
                severity: given("severity"),
                severity_color: given("severityColor"),
                state: given("state"),
                state_color: given("stateColor"),
                created_at: given("at").ok_or("a time")?.parse()?,
            });
        }
        items.sort_by_key(|item| item.created_at);
        let mut email = from_project(one["project"].as_str().ok_or("a project")?, &items);
        assert_eq!(email.subject, one["subject"]);
        assert_eq!(email.vars.remove("rows").as_ref(), Some(&one["rows"]));
        assert_eq!(Value::Object(email.vars), one["vars"]);
    }
    Ok(())
}

#[test]
fn updates_of_one_incident_are_one_line_in_the_words_of_the_newest() {
    let i1 = |item| on("incidents/i1", "incidents", item);
    let email = from_acme(&[
        i1(incident(0, "Checkout is down")),
        i1(incident(60, "Checkout is down - acknowledged")),
        i1(incident(120, "Checkout is down - investigating")),
        i1(RollupItem {
            event_type: STATE_CHANGED.to_owned(),
            ..incident(180, "Checkout is down - resolved")
        }),
    ]);
    assert_eq!(column(&email, "title"), ["Checkout is down - resolved"]);
    let said = column(&email, "metaLabel");
    assert_eq!(said, ["4 updates \u{b7} latest 12:03 UTC"]);
    assert_eq!(
        column(&email, "link"),
        [format!("{DASHBOARD}/incidents/i1")]
    );
    assert_eq!(column(&email, "hasLink"), ["true"]);

    let i9 = |item| on("incidents/i9", "incidents", item);
    let email = from_acme(&[
        i9(incident(0, "Old incident")),
        i9(incident(30, "Old incident again")),
        i1(incident(600, "Fresh incident")),
    ]);
    let titles = ["Fresh incident", "Old incident again"];
    assert_eq!(column(&email, "title"), titles, "the newest first");
}

#[test]
fn what_has_no_link_is_told_apart_by_what_happened_and_its_words() {
    let probe = |event_type: &str, item| RollupItem {
        event_type: event_type.to_owned(),
        category: "probes".to_owned(),
        ..item
    };
    let email = from_acme(&[
        probe("status", incident(0, "Probe eu-west is disconnected")),
        probe("status", incident(60, "Probe eu-west is disconnected")),
        probe("status", incident(120, "Probe us-east is disconnected")),
        probe("owner", incident(180, "Probe us-east is disconnected")),
    ]);
    let said = [
        "12:03 UTC",
        "12:02 UTC",
        "2 updates \u{b7} latest 12:01 UTC",
    ];
    assert_eq!(column(&email, "metaLabel"), said);
    assert_eq!(column(&email, "hasLink"), ["false"; 3]);
    assert_eq!(column(&email, "link"), [""; 3]);
}

#[test]
fn severity_and_state_are_those_of_the_newest_update() {
    let i1 = |item| on("incidents/i1", "incidents", item);
    let red_then = |newest: RollupItem| {
        let first = with("Critical", "Created", incident(60, "Checkout is down"));
        let email = from_acme(&[i1(painted("#dc2626", "#ef4444", first)), i1(newest)]);
        [
            "title",
            "severity",
            "severityColor",
            "currentState",
            "currentStateColor",
        ]
        .map(|field| column(&email, field).join("|"))
    };
    let recovered = |seconds| incident(seconds, "Recovered");
    let green = painted(
        "#facc15",
        "#22c55e",
        with("Low", "Resolved", recovered(120)),
    );
    let green = red_then(green);
    assert_eq!(
        green,
        ["Recovered", "Low", "#facc15", "Resolved", "#22c55e"]
    );
    // The last one of the same moment.
    let same = red_then(with("Warning", "Resolved", recovered(60)));
    assert_eq!(same, ["Recovered", "Warning", "", "Resolved", ""]);
    // An older severity or state is not said of the newest update.
    assert_eq!(red_then(recovered(120)), ["Recovered", "", "", "", ""]);
    let state = red_then(with("", "Resolved", recovered(120)));
    assert_eq!(state, ["Recovered", "", "", "Resolved", ""]);
    let severity = red_then(with("Warning", "", recovered(120)));
    assert_eq!(severity, ["Recovered", "Warning", "", "", ""]);

    let email = from_acme(&[
        i1(with("Critical", "Investigating", incident(0, "Database"))),
        on(
            "alerts/a1",
            "alerts",
            with("Warning", "Resolved", incident(120, "Disk")),
        ),
        on(
            "incidents/i2",
            "incidents",
            with("Major", "Acknowledged", incident(60, "API")),
        ),
    ]);
    assert_eq!(column(&email, "title"), ["API", "Database", "Disk"]);
    assert_eq!(column(&email, "severity"), ["Major", "Critical", "Warning"]);
    let states = ["Acknowledged", "Investigating", "Resolved"];
    assert_eq!(column(&email, "currentState"), states);
}

#[test]
fn a_line_says_no_more_than_is_known() {
    let shown = |item| {
        let email = from_acme(&[item]);
        ["hasDetails", "hasSeverity", "hasCurrentState"]
            .map(|field| column(&email, field).join("|"))
    };
    let alert = || incident(0, "Alert");
    assert_eq!(shown(with("Critical", "Resolved", alert())), ["true"; 3]);
    let severity = shown(with("Critical", "", alert()));
    assert_eq!(severity, ["true", "true", "false"]);
    let state = shown(with("", "Resolved", alert()));
    assert_eq!(state, ["true", "false", "true"]);
    for category in ROLLUP_CATEGORY_ORDER {
        let item = on("x", category, alert());
        assert_eq!(shown(item), ["false"; 3], "{category}");
    }
    assert_eq!(shown(with("   \t\n", "   \t\n", alert())), ["false"; 3]);
}

#[test]
fn severity_and_state_are_written_in_the_colours_of_the_project() -> TestResult {
    let row = |severity: &str, state: &str| {
        let item = with("Critical", "Investigating", incident(0, "Checkout is down"));
        from_acme(&[painted(severity, state, item)]).vars["rows"][0].clone()
    };
    let shown = row("#DC2626", "rgb(34, 197, 94)");
    assert_eq!(shown["severityColor"], "#dc2626");
    assert_eq!(shown["hasSeverityColor"], "true");
    assert_eq!(shown["currentStateColor"], "#22c55e");
    assert_eq!(shown["hasCurrentStateColor"], "true");

    // The name is written in a shade that can be read, the dot keeps the colour itself.
    let pale = row("#fde68a", "#22c55e");
    assert_eq!(pale["severityColor"], "#fde68a");
    for name in ["severityTextColor", "currentStateTextColor"] {
        let color = pale[name].as_str().and_then(parse_color).ok_or(name)?;
        assert!(contrast_ratio(color, EMAIL_COLOR_SURFACE) >= EMAIL_COLOR_TEXT_CONTRAST);
    }

    for no_color in [
        "red",
        "",
        "#fff; background-image: url(https://evil.example/t.gif)",
        "rgb(1, 2, 3); position: fixed",
        "#fff\" onmouseover=\"alert(1)",
    ] {
        let shown = row(no_color, no_color);
        assert_eq!(shown["severity"], "Critical");
        for name in ["severity", "currentState"] {
            assert_eq!(shown[format!("{name}Color")], "", "{no_color}");
            assert_eq!(shown[format!("{name}TextColor")], "", "{no_color}");
        }
        assert_eq!(shown["hasSeverityColor"], "false");
        assert_eq!(shown["hasCurrentStateColor"], "false");
    }

    // Without a name there is nothing to paint.
    let nameless = painted("#dc2626", "#22c55e", incident(0, "Checkout is down"));
    let email = from_acme(&[nameless]);
    assert_eq!(column(&email, "severityColor"), [""]);
    assert_eq!(column(&email, "currentStateColor"), [""]);
    Ok(())
}

/// One notification each about `count` things of a kind, a minute apart, after `items`.
fn add(items: &mut Vec<RollupItem>, category: &str, count: usize) {
    for index in 0..count {
        let seconds = i64::try_from(items.len()).unwrap_or(0) * 60;
        let item = incident(seconds, &format!("{category} {index}"));
        items.push(on(&format!("{category}/{index}"), category, item));
    }
}

fn spread(counts: &[(&str, usize)]) -> Vec<RollupItem> {
    let mut items = Vec::new();
    for (category, count) in counts {
        add(&mut items, category, *count);
    }
    items
}

#[test]
fn every_notification_is_counted_by_its_kind() {
    let counted = |items: &[RollupItem]| from_acme(items).vars["categoryCounts"].clone();
    // Also those that no line is left for.
    let storm = spread(&[("monitors", 200), ("incidents", 100)]);
    assert_eq!(counted(&storm), "200 Monitors \u{b7} 100 Incidents");
    assert_eq!(column(&from_acme(&storm), "title").len(), MOST_LINES);
    let few = spread(&[("status-pages", 1), ("alerts", 1), ("monitors", 2)]);
    let in_order = "2 Monitors \u{b7} 1 Alerts \u{b7} 1 Status Pages";
    assert_eq!(counted(&few), in_order);
    assert_eq!(counted(&spread(&[("quantum-widgets", 1)])), "1 Other");
}

#[test]
fn the_lines_stand_under_the_headings_of_their_kinds() {
    let checkout = |item| on("incidents/i1", "incidents", item);
    let mixed = [
        on(
            "probes/p1",
            "probes",
            incident(0, "Probe eu-west is disconnected"),
        ),
        on(
            "monitors/m1",
            "monitors",
            incident(60, "api.acme.com is offline"),
        ),
        checkout(incident(120, "Checkout is down")),
        checkout(incident(180, "Checkout is down - acknowledged")),
        on("alerts/a1", "alerts", incident(240, "Error rate above 5%")),
    ];
    let email = from_acme(&mixed);
    let expected = [
        ("Incidents", "2 updates", "Checkout is down - acknowledged"),
        ("Alerts", "1 update", "Error rate above 5%"),
        ("Monitors", "1 update", "api.acme.com is offline"),
        ("Probes", "1 update", "Probe eu-west is disconnected"),
    ];
    let expected = expected
        .map(|(label, count, title)| (label.to_owned(), count.to_owned(), vec![title.to_owned()]));
    assert_eq!(sections(&email), expected);
    assert_eq!(email.vars["summaryCount"], "5 notifications");

    let newer = [
        incident(0, "Oldest"),
        incident(60, "Middle"),
        incident(120, "Newest"),
    ];
    let of_one_kind = &sections(&from_acme(&newer))[0];
    assert_eq!(of_one_kind.2, ["Newest", "Middle", "Oldest"]);

    let every_kind: Vec<_> = ROLLUP_CATEGORY_ORDER
        .iter()
        .map(|kind| (*kind, 1))
        .collect();
    let headings = sections(&from_acme(&spread(&every_kind)));
    let headings: Vec<_> = headings.iter().map(|(label, ..)| label.as_str()).collect();
    let labels = ROLLUP_CATEGORY_ORDER
        .iter()
        .map(|kind| rollup_category_label(kind));
    assert_eq!(headings, labels.collect::<Vec<_>>());
    let unknown = sections(&from_acme(&spread(&[("quantum-widgets", 1)])));
    assert_eq!(unknown[0].0, "Other");
}

#[test]
fn every_second_line_under_a_heading_is_shaded() {
    let shades = |items: &[RollupItem]| column(&from_acme(items), "rowBackground");
    let (white, gray) = ("#ffffff", "#f7f9fc");
    assert_eq!(shades(&spread(&[("incidents", 1)])), [white]);
    let five = shades(&spread(&[("incidents", 5)]));
    assert_eq!(five, [white, gray, white, gray, white]);
    let two_kinds = shades(&spread(&[("incidents", 3), ("monitors", 2)]));
    assert_eq!(two_kinds, [white, gray, white, white, gray]);
}

#[test]
fn a_hundred_lines_are_listed_and_the_others_are_counted() {
    // Of 150 the oldest fifty were updated once.
    let mut items = spread(&[("incidents", 150)]);
    for index in 0..50 {
        let update = RollupItem {
            created_at: items[index].created_at + ChronoDuration::seconds(1),
            ..items[index].clone()
        };
        items.push(update);
    }
    let email = from_acme(&items);
    assert_eq!(column(&email, "title").len(), 100);
    assert_eq!(email.vars["hasMore"], "true");
    let more = "Showing the 100 most recent. 50 more updates (covering 100 notifications) are not listed here. Open the project to see everything.";
    assert_eq!(email.vars["moreTextHtml"], more);
    // From the oldest, though it is not listed.
    assert_eq!(email.vars["summaryWindow"], "12:00 UTC to 14:29 UTC");

    let email = from_acme(&spread(&[("incidents", 101)]));
    let more = "Showing the 100 most recent. 1 more update (covering 1 notification) is not listed here. Open the project to see everything.";
    assert_eq!(email.vars["moreTextHtml"], more);

    let email = from_acme(&spread(&[("incidents", 100)]));
    assert_eq!(email.vars["hasMore"], "false");
    assert_eq!(email.vars["moreTextHtml"], "");
}

#[test]
fn the_subject_says_how_many_notifications_of_which_kind() {
    let subject = |counts: &[(&str, usize)]| from_acme(&spread(counts)).subject;
    let twelve = subject(&[("incidents", 12)]);
    assert_eq!(twelve, "[Acme] 12 notifications: 12 Incidents");
    let storm = subject(&[("monitors", 2), ("incidents", 5)]);
    assert_eq!(storm, "[Acme] 7 notifications: 5 Incidents, 2 Monitors");
    let three = subject(&[("incidents", 3), ("monitors", 2), ("alerts", 1)]);
    let all = "[Acme] 6 notifications: 3 Incidents, 2 Monitors, 1 Alerts";
    assert_eq!(three, all);
    let kinds = ["incidents", "monitors", "alerts", "probes", "status-pages"];
    let five: Vec<_> = kinds.into_iter().zip([5, 4, 3, 2, 1]).collect();
    let some = "[Acme] 15 notifications: 5 Incidents, 4 Monitors, 3 Alerts +2 more";
    assert_eq!(subject(&five), some);

    let two = [incident(0, "a"), incident(1, "b")];
    for (project, named) in [
        ("{{constructor}}", "constructor".to_owned()),
        ("", "your project".to_owned()),
        (&*"P".repeat(200), format!("{}…", "P".repeat(59))),
    ] {
        let subject = from_project(project, &two).subject;
        assert_eq!(subject, format!("[{named}] 2 notifications: 2 Incidents"));
    }
    for (title, shown) in [
        ("Checkout is down", "Checkout is down".to_owned()),
        ("{{projectName}} is down", "projectName is down".to_owned()),
        (&*"T".repeat(200), format!("{}…", "T".repeat(79))),
    ] {
        let email = from_acme(&[incident(0, title)]);
        assert_eq!(email.subject, format!("[Acme] 1 notification: {shown}"));
        assert!(email.is_subject_literal);
    }
}

#[test]
fn times_are_in_utc_with_the_day_when_there_are_several() {
    let times = |seconds: &[i64]| {
        let items: Vec<_> = seconds
            .iter()
            .map(|seconds| incident(*seconds, &format!("Event {seconds}")))
            .collect();
        let email = from_acme(&items);
        let mut said = column(&email, "metaLabel");
        said.push(
            email.vars["summaryWindow"]
                .as_str()
                .unwrap_or("?")
                .to_owned(),
        );
        said
    };
    let hour = 60 * 60;
    let early = times(&[-8 * hour + 5 * 60]);
    assert_eq!(early, ["04:05 UTC", "04:05 UTC"]);
    let same_minute = times(&[0, 30]);
    assert_eq!(same_minute, ["12:00 UTC", "12:00 UTC", "12:00 UTC"]);
    let one_day = times(&[-12 * hour + 60, 12 * hour - 60]);
    let window = "00:01 UTC to 23:59 UTC";
    assert_eq!(one_day, ["23:59 UTC", "00:01 UTC", window]);
    let past_midnight = times(&[12 * hour - 600, 12 * hour + 600]);
    let window = "Sep 3, 23:50 UTC to Sep 4, 00:10 UTC";
    let dated = ["Sep 4, 00:10 UTC", "Sep 3, 23:50 UTC", window];
    assert_eq!(past_midnight, dated);
}

#[test]
fn the_email_says_that_nothing_was_held_back_and_how_to_get_each_one() -> TestResult {
    let one = from_acme(&[incident(0, "Checkout is down")]);
    assert_eq!(one.vars["rollupTitle"], "1 notification from Acme");
    assert_eq!(one.vars["summaryCount"], "1 notification");
    let grouped =
        "OneUptime grouped this notification from Acme into a single email. Nothing was suppressed.";
    assert_eq!(one.vars["rollupIntroHtml"], grouped);
    let two = from_acme(&[incident(0, "a"), incident(1, "b")]);
    assert_eq!(two.vars["rollupTitle"], "2 notifications from Acme");
    let grouped = "OneUptime grouped these 2 notifications from Acme into a single email instead of sending 2 separate messages. Nothing was suppressed.";
    assert_eq!(two.vars["rollupIntroHtml"], grouped);

    let html = html(&two)?;
    for said in [
        "2 notifications from Acme",
        grouped,
        "OneUptime groups owner notifications into a single email when several arrive at once",
        "turn off email rollup for this project in your email preferences",
        "https://oneuptime.example.com/dashboard/p1/user-settings/email-preferences",
        "https://oneuptime.example.com/dashboard/p1/home",
    ] {
        assert!(html.contains(said), "{said}: {html}");
    }
    Ok(())
}

#[test]
fn names_are_shown_as_they_are_written() -> TestResult {
    let project = "A&B <\"Corp\"> 'Ltd'";
    let title = "Disk \"sda1\" > 90% & <b>hot</b> at 'eu-west'";
    let severity = "P0 <urgent> & \"customer-facing\"";
    let state = "L'équipe enquête \u{2014} {{customState}}";
    let hostile = with(severity, state, incident(0, title));
    let email = from_project(project, &[on("incidents/i1", "incidents", hostile)]);
    assert_eq!(column(&email, "title"), [title]);
    let html = html(&email)?;
    assert!(!html.contains("<b>hot</b>") && !html.contains("<urgent>"));
    let read = [
        ("&#x27;", "'"),
        ("&#39;", "'"),
        ("&quot;", "\""),
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&amp;", "&"),
    ]
    .iter()
    .fold(html, |html, (entity, sign)| html.replace(entity, sign));
    let from = format!("1 notification from {project}");
    let grouped = format!("OneUptime grouped this notification from {project} into");
    for name in [title, severity, state, &from, &grouped] {
        assert!(read.contains(name), "{name}: {read}");
    }
    Ok(())
}

/// From the emails that are held back to the one that stands for them.
#[tokio::test]
async fn the_fifth_incident_of_a_storm_and_what_follows_come_in_one_email() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_row(&pool, "", "Project", json!({ "name": "Shop" })).await?;
    let user = json!({ "name": "Ada", "email": "ada@example.com" });
    let user = seed_row(&pool, "", "User", user).await?;
    let team = json!({ "name": "Owners" });
    let team = seed_row(&pool, &project, "Team", team).await?;
    for (table, row) in [
        (
            "TeamMember",
            json!({ "teamId": team, "hasAcceptedInvitation": true }),
        ),
        (
            "UserEmail",
            json!({ "email": "ada@example.com", "verificationCode": "1", "isVerified": true }),
        ),
        (
            "UserNotificationSetting",
            json!({ "eventType": CREATED, "alertByEmail": true }),
        ),
        (
            "UserNotificationSetting",
            json!({ "eventType": STATE_CHANGED, "alertByEmail": true }),
        ),
    ] {
        let mut row = row;
        row["userId"] = json!(user);
        seed_row(&pool, &project, table, row).await?;
    }
    let (project_id, user_id) = (project.parse()?, user.parse()?);

    let told = [
        (
            1,
            CREATED,
            "Critical Incident",
            "#dc2626",
            "Identified",
            "#f59e0b",
        ),
        (
            2,
            CREATED,
            "Critical Incident",
            "#dc2626",
            "Identified",
            "#f59e0b",
        ),
        (
            3,
            CREATED,
            "Critical Incident",
            "#dc2626",
            "Identified",
            "#f59e0b",
        ),
        (
            4,
            CREATED,
            "Critical Incident",
            "#dc2626",
            "Identified",
            "#f59e0b",
        ),
        (
            5,
            CREATED,
            "Critical Incident",
            "#dc2626",
            "Identified",
            "#f59e0b",
        ),
        (
            6,
            CREATED,
            "Low Incident",
            "#2563eb",
            "Identified",
            "#f59e0b",
        ),
        (
            5,
            STATE_CHANGED,
            "Critical Incident",
            "#dc2626",
            "Resolved",
            "#16a34a",
        ),
    ];
    for (minute, (number, event, severity, severity_color, state, state_color)) in
        told.into_iter().enumerate()
    {
        let envelope = json!({
            "subject": format!("Incident {number} is {state}"),
            "vars": {
                "incidentViewLink": format!("https://oneuptime.example.com/dashboard/{project}/incidents/{number}"),
                "incidentSeverity": severity,
                "incidentSeverityColor": severity_color,
                "currentState": state,
                "currentStateColor": state_color,
            },
        });
        let envelope = serde_json::from_value(envelope)?;
        let when = at(i64::try_from(minute)? * 60);
        let address = "ada@example.com";
        let sent = record_or_defer_owner_email(
            &pool, project_id, user_id, address, event, &envelope, when,
        );
        let waits = matches!(sent.await, EmailRollupDecision::DeferredToRollup);
        assert_eq!(waits, minute >= 4, "{number}");
    }

    let (mail, emails) = capture_mail_service(&pool, false);
    let deps = test_deps(pool.clone()).with_mail_service(mail);
    assert_eq!(
        flush_due_email_rollups(&deps, &JobDeadline::none(), &CronRunReport::new()).await?,
        1
    );
    let sent = std::mem::take(&mut *emails.lock().await);
    let [(to, subject, html)] = sent.as_slice() else {
        return Err(format!("{} emails", sent.len()).into());
    };
    assert_eq!(to, "ada@example.com");
    assert_eq!(subject, "[Shop] 3 notifications: 3 Incidents");
    for said in [
        "12:04 UTC to 12:06 UTC",
        "Incident 5 is Resolved",
        "2 updates \u{b7} latest 12:06 UTC",
        "Critical Incident",
        "background-color: #dc2626",
        "Resolved",
        "background-color: #16a34a",
        "Incident 6 is Identified",
        "12:05 UTC",
        "Low Incident",
        "background-color: #2563eb",
    ] {
        assert!(html.contains(said), "{said}: {html}");
    }
    assert!(!html.contains("Incident 5 is Identified"), "{html}");
    assert!(!html.contains("when I am the owner"), "{html}");
    let ended: (String, i32) =
        sqlx::query_as(r#"SELECT "status", "itemCount" FROM "UserNotificationEmailRollupBatch""#)
            .fetch_one(&pool)
            .await?;
    assert_eq!(ended, ("Sent".to_owned(), 3));
    Ok(())
}
