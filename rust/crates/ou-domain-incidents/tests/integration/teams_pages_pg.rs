//! Pages people send from Microsoft Teams, from what they write to the bot or the card it answers
//! with to whom they reach (#16932): the alert a page opens, the runs it starts, the emails that
//! go out, and what the conversation shows.

use ou_db_pg::InteractionProps;
use ou_notifications::teams::fake_microsoft::BOT_SIGN_IN;
use serde_json::json;
use uuid::Uuid;

use crate::on_call_world::{Kind, Severity, State, TestResult, ADA, BOB, CAT, DAN, EVE, FAY};
use crate::teams_world::{
    field, offers, said, Teams, GROUP_CHAT, OPS, OWN_CHAT, PLATFORM, WAR_ROOM,
};

/// The card pages about a new alert, with the message as its title: the same as in Slack and in
/// the Dashboard. Then it is gone.
#[tokio::test]
async fn a_page_from_the_card_opens_an_alert_and_starts_its_policy() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    w.policy("Primary", &[(&[BOB], 5)]).await?;
    w.on_call_now("Nightly", CAT).await?;
    w.team("Database", &[DAN]).await?;

    teams.deliver(&teams.message(ADA, OPS, "page", &[])).await?;
    let form = teams.form(OPS)?;
    assert_eq!(
        offers(&form, "pageTargets"),
        [
            "Schedule · Nightly (Cat Stevens on call now)",
            "Person · Ada Lovelace (you)",
            "Person · Bob Kahn",
            "Person · Cat Stevens",
            "Person · Dan Rather",
            "Person · Fay Wray",
            "Team · Database",
            "Team · SRE",
            "Policy · Primary",
        ]
    );
    assert!(field(&form, "pageAs").is_none(), "{form}");

    // Nobody picked, nothing written: the card stays, and says so.
    teams.submit(ADA, OPS, &form, (&[], " ")).await?;
    let shown = teams.microsoft.said_in(OPS);
    let told = shown.last().ok_or("no answer")?;
    assert!(
        told.ends_with("Pick who to page. Write what the page is about."),
        "{shown:?}"
    );
    assert_eq!(w.count("Alert").await?, 0);

    let title = "Checkout is failing for everybody";
    teams
        .submit(ADA, OPS, &form, (&["Policy · Primary"], title))
        .await?;
    let alert = w.alert_called(title).await?;
    assert_eq!(w.paged(Kind::Alert, alert, 1).await?, ["Bob"]);
    let (root_cause, severity): (String, Uuid) =
        sqlx::query_as(r#"SELECT "rootCause", "alertSeverityId" FROM "Alert" WHERE "_id" = $1"#)
            .bind(alert)
            .fetch_one(&w.pool)
            .await?;
    assert_eq!(
        root_cause,
        "Created by **Ada Lovelace** from Microsoft Teams to page people."
    );
    assert_eq!(severity, Kind::Alert.severity(Severity::Critical));
    let runs = w.runs(Kind::Alert, alert).await?;
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0].policy, "Primary");
    let sent = w.mail.sent();
    let [(to, subject)] = &sent[..] else {
        return Err(format!("{sent:?}").into());
    };
    assert_eq!(to, "bob");
    assert!(
        subject.starts_with("ACTION REQUIRED: ") && subject.contains(title),
        "{subject}"
    );

    // The form is gone. Ada is told what was started, and the channel how it goes on.
    assert!(teams.form(OPS).is_err());
    let shown = teams.microsoft.said_in(OPS);
    let told = format!("📟 Started on-call policy Primary for Alert #1: “{title}”");
    assert!(shown.iter().any(|said| said.contains(&told)), "{shown:?}");
    let run = shown
        .iter()
        .find(|said| said.starts_with("📟 Primary is paging for Alert #1"));
    let run = run.ok_or_else(|| format!("no run in {shown:?}"))?;
    assert!(run.contains(&format!("“{title}”")), "{run}");
    assert!(run.contains("Bob Kahn: paged once · by email"), "{run}");
    assert!(
        !format!("{shown:?}").to_lowercase().contains("test page"),
        "{shown:?}"
    );
    // The bot signs in where the server's app is registered, not where the project is.
    let signed_in = teams.entra.sign_ins();
    assert!(
        signed_in.contains(&BOT_SIGN_IN.to_string()),
        "{signed_in:?}"
    );
    Ok(())
}

/// A card pages people, teams, schedules and policies, one of them or several together.
#[tokio::test]
async fn a_card_pages_whomever_it_offers() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    w.policy("Primary", &[(&[BOB], 5)]).await?;
    w.on_call_now("Nightly", CAT).await?;
    w.team("Database", &[FAY]).await?;
    let nightly = "Schedule · Nightly (Cat Stevens on call now)";
    for (picked, people) in [
        (&["Person · Dan Rather"][..], &["Dan"][..]),
        (&["Team · Database"], &["Fay"]),
        (&[nightly], &["Cat"]),
        (&["Policy · Primary"], &["Bob"]),
        (
            &[
                "Person · Dan Rather",
                "Team · Database",
                nightly,
                "Policy · Primary",
            ],
            &["Bob", "Cat", "Dan", "Fay"],
        ),
    ] {
        teams.deliver(&teams.message(ADA, OPS, "page", &[])).await?;
        let form = teams.form(OPS)?;
        let title = format!("For {}", picked.join(", "));
        teams.submit(ADA, OPS, &form, (picked, &title)).await?;
        let alert = w.alert_called(&title).await?;
        assert_eq!(
            w.paged(Kind::Alert, alert, people.len()).await?,
            people,
            "{title}"
        );
    }
    assert_eq!(w.count("Alert").await?, 5);
    Ok(())
}

/// With somebody mentioned and a message the page goes out at once, in a channel and in a chat,
/// and only once for a message Teams delivers twice.
#[tokio::test]
async fn a_message_that_says_it_all_pages_at_once() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    // Cat's account is connected to nobody: her email address says who she is.
    let mentions = [(BOB, "Bob"), (CAT, "Cat")];
    let mentioned = "<at>Bob</at> <at>Cat</at>";
    for (place, title) in [
        (OPS, "Checkout is slow"),
        (GROUP_CHAT, "Search is slow"),
        (OWN_CHAT, "Login is slow"),
    ] {
        let message = teams.message(ADA, place, &format!("page {mentioned} {title}"), &mentions);
        teams.deliver(&message).await?;
        teams.deliver(&message).await?;
        let alert = w.alert_called(title).await?;
        assert_eq!(w.paged(Kind::Alert, alert, 2).await?, ["Bob", "Cat"]);
        // The place shows the page, so Ada is told nothing more.
        let shown = teams.microsoft.said_in(place);
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert!(
            shown[0].starts_with("📟 Ada Lovelace is paging for Alert #"),
            "{shown:?}"
        );
        assert!(shown[0].contains(&format!("“{title}”")), "{shown:?}");
    }
    assert_eq!(w.count("Alert").await?, 3);

    // Somebody OneUptime cannot tell is picked on the card, which keeps the rest.
    let mentions = [(BOB, "Bob"), (EVE, "Zed")];
    let text = "page <at>Bob</at> <at>Zed</at> Mail is slow";
    teams
        .deliver(&teams.message(ADA, OPS, text, &mentions))
        .await?;
    let form = teams.form(OPS)?;
    assert!(
        said(&form).contains("OneUptime can't tell who @Zed is"),
        "{form}"
    );
    let picked = field(&form, "pageTargets").map(|field| field["value"].clone());
    assert_eq!(picked, Some(json!(format!("user:{BOB}"))));
    let message = field(&form, "pageMessage").map(|field| field["value"].clone());
    assert_eq!(message, Some(json!("Mail is slow")));
    assert_eq!(w.count("Alert").await?, 3);
    Ok(())
}

/// A tag pages whoever is on call in the schedules it follows. Teams mentions it by an ID of its
/// own, so its name tells it, where no other tag has that name.
#[tokio::test]
async fn a_tag_pages_the_schedules_it_follows() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    let nightly = w.on_call_now("Nightly", CAT).await?;
    let tags = "MicrosoftTeams";
    w.group_in(tags, ("tag-payments", "Payments"), &[nightly])
        .await?;
    let page = |title: &str| {
        let text = format!("page <at>payments</at> {title}");
        let mut message = teams.message(ADA, OPS, &text, &[]);
        let mention = json!({
            "type": "mention", "text": "<at>payments</at>",
            "mentioned": { "id": "MjQzMTk0", "name": "payments" },
        });
        if let Some(entities) = message["entities"].as_array_mut() {
            entities.push(mention);
        }
        message
    };
    teams.deliver(&page("Checkout is slow")).await?;
    let alert = w.alert_called("Checkout is slow").await?;
    assert_eq!(w.paged(Kind::Alert, alert, 1).await?, ["Cat"]);

    w.group_in(tags, ("tag-of-another-team", "Payments"), &[nightly])
        .await?;
    teams.deliver(&page("Search is slow")).await?;
    let form = teams.form(OPS)?;
    let note = "OneUptime can't page @payments: it isn't connected to an on-call schedule you can see. Pick the on-call schedule, the team or the people below.";
    assert!(said(&form).contains(note), "{form}");
    let message = field(&form, "pageMessage").map(|field| field["value"].clone());
    assert_eq!(message, Some(json!("Search is slow")));
    assert_eq!(w.count("Alert").await?, 1);
    Ok(())
}

/// In an incident's channel a page is about the incident, and creates nothing.
#[tokio::test]
async fn a_page_in_an_incidents_channel_is_about_the_incident() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    let incident = w.open(Kind::Incident, Severity::Low, &[]).await?;
    sqlx::query(r#"UPDATE "Incident" SET "postUpdatesToWorkspaceChannels" = $2 WHERE "_id" = $1"#)
        .bind(incident)
        .bind(json!([{
            "id": WAR_ROOM.id(), "name": "incident-1", "teamId": PLATFORM,
            "workspaceType": "MicrosoftTeams",
        }]))
        .execute(&w.pool)
        .await?;

    let text = "page <at>Bob</at> please look at the queue";
    teams
        .deliver(&teams.message(ADA, WAR_ROOM, text, &[(BOB, "Bob")]))
        .await?;
    assert_eq!(w.paged(Kind::Incident, incident, 1).await?, ["Bob"]);
    let run: (Option<Uuid>, Option<String>, bool) = sqlx::query_as(
        r#"SELECT "triggeredByUserId", "pageMessage", "isObserverPage"
           FROM "OnCallDutyPolicyExecutionLog" WHERE "triggeredByIncidentId" = $1"#,
    )
    .bind(incident)
    .fetch_one(&w.pool)
    .await?;
    let message = Some("please look at the queue".to_string());
    assert_eq!(run, (Some(ADA), message, false));

    // The card keeps people informed too, who need no message.
    teams
        .deliver(&teams.message(ADA, WAR_ROOM, "page", &[]))
        .await?;
    let form = teams.form(WAR_ROOM)?;
    assert!(said(&form).contains("#1 Checkout down"), "{form}");
    let observers = "Observers: keep them informed";
    assert_eq!(
        offers(&form, "pageAs"),
        ["Responders: they take it on", observers]
    );
    teams
        .submit(
            ADA,
            WAR_ROOM,
            &form,
            (&["Person · Cat Stevens", observers], ""),
        )
        .await?;
    assert_eq!(w.paged(Kind::Incident, incident, 2).await?, ["Bob", "Cat"]);
    let observed: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog" WHERE "isObserverPage""#,
    )
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(observed, 1);

    // Resolved while a card was open: nobody is paged about it, nor about something new.
    teams
        .deliver(&teams.message(ADA, WAR_ROOM, "page", &[]))
        .await?;
    let form = teams.form(WAR_ROOM)?;
    let resolved = State::Resolved;
    w.move_to(
        Kind::Incident,
        incident,
        resolved,
        &InteractionProps::root(),
    )
    .await?;
    teams
        .submit(ADA, WAR_ROOM, &form, (&["Person · Dan Rather"], ""))
        .await?;
    let shown = teams.microsoft.said_in(WAR_ROOM);
    let why = "Incident #1 was resolved after the form opened, so nobody was paged.";
    assert!(shown.iter().any(|said| said.contains(why)), "{shown:?}");
    w.settle().await;
    assert_eq!(w.runs(Kind::Incident, incident).await?.len(), 2);
    assert_eq!(w.count("Alert").await?, 0);
    Ok(())
}

/// Who may not page is told, and nothing is written. Somebody whose account is not connected is
/// asked to connect it.
#[tokio::test]
async fn who_may_not_page_is_told() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    let text = "page <at>Bob</at> Checkout is slow";
    let mentions = [(BOB, "Bob")];
    teams
        .deliver(&teams.message(FAY, OPS, text, &mentions))
        .await?;
    let cards = teams.microsoft.cards_in(OPS);
    assert_eq!(cards.len(), 1, "{cards:?}");
    assert_eq!(
        cards[0]["actions"][0]["title"],
        "Connect Microsoft Teams account"
    );

    // Eve is in the project, and may do nothing there.
    w.team("Guests", &[EVE]).await?;
    teams.connect(EVE).await?;
    teams
        .deliver(&teams.message(EVE, OPS, text, &mentions))
        .await?;
    let shown = teams.microsoft.said_in(OPS);
    let told = shown.last().ok_or("no answer")?;
    assert!(
        told.contains("You do not have permission to page people."),
        "{shown:?}"
    );
    w.settle().await;
    assert_eq!(w.count("Alert").await?, 0);
    assert_eq!(w.count("OnCallDutyPolicyExecutionLog").await?, 0);
    Ok(())
}
