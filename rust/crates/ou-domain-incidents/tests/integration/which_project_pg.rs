//! Which project something in a chat is for, when a Slack workspace or a Microsoft 365
//! organization is connected to several (#16942): whoever is in more than one of them is asked,
//! and it is done in the one they choose. A record's channel, a form, a card and a Home tell
//! their own.

use std::sync::Arc;

use async_trait::async_trait;
use ou_notifications::chat_ai::{ChatAiAnswer, ChatAiAnswerer, ChatAiOutcome, ChatAiRequest};
use parking_lot::Mutex;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::chat_pages_pg::{said, until, Chat, Form, OPS};
use crate::on_call_world::{run_sql, Kind, OnCallWorld, TestResult, ADA, BOB, PROJECT};
use crate::slack_commands_pg::{
    buttons, channel_of_record, closed, press_on, shortcut, titles, WAR_ROOM,
};
use crate::teams_commands_pg::channel_of;
use crate::teams_world::{self, field, offers, told, Place, Teams};

const ASKED_IN_SLACK: &str = "Which project is this for? This Slack workspace is connected to more than one OneUptime project, and OneUptime can't tell which one you mean here.";
const ASKED_IN_TEAMS: &str = "Which project is this for?\n\nThis Microsoft 365 organization is connected to more than one OneUptime project.";

/// An AI with one answer to everything.
#[derive(Debug, Clone, Default)]
pub(crate) struct Oracle(Arc<Mutex<Vec<ChatAiRequest>>>);

impl Oracle {
    /// What it was asked.
    pub(crate) fn requests(&self) -> Vec<ChatAiRequest> {
        self.0.lock().clone()
    }

    /// The questions it was asked, each with its project.
    fn asked(&self) -> Vec<(Uuid, String)> {
        let asked = self.requests().into_iter();
        asked
            .map(|asked| (asked.project_id, asked.question))
            .collect()
    }
}

#[async_trait]
impl ChatAiAnswerer for Oracle {
    async fn check_before_answering(&self, _: Uuid) -> Option<String> {
        None
    }

    async fn answer_question(&self, request: ChatAiRequest) -> ChatAiOutcome {
        self.0.lock().push(request);
        ChatAiOutcome::Answered(ChatAiAnswer {
            content_in_markdown: "All is well.".to_string(),
            citations: Vec::new(),
            stop_note_in_markdown: None,
        })
    }
}

impl OnCallWorld {
    /// Another project, which `people` own, with a severity and states of its own.
    async fn another_project(&self, name: &str, people: &[Uuid]) -> TestResult<Uuid> {
        let [project, team] = [(); 2].map(|()| Uuid::new_v4());
        let mut rows = format!(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ('{project}', 1, '{name}', '{project}');
               INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{team}', 1, '{project}', 'Owners', 'owners-{project}');"#
        );
        for person in people {
            rows.push_str(&format!(
                r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "invitationAcceptedAt")
                   VALUES (1, '{project}', '{team}', '{person}', true, now());"#
            ));
        }
        for table in ["Incident", "Alert"] {
            rows.push_str(&format!(
                r#"INSERT INTO "{table}Severity" ("version", "projectId", "name", "slug", "color", "order")
                   VALUES (1, '{project}', 'Urgent', 'urgent-{project}', '#dc2626', 1);"#
            ));
            for (order, state) in [(1, "Created"), (2, "Acknowledged"), (3, "Resolved")] {
                // Only an incident's state has a slug.
                let (slug_column, slug) = match table {
                    "Incident" => (r#""slug", "#, format!("'{state}', ")),
                    _ => ("", String::new()),
                };
                rows.push_str(&format!(
                    r#"INSERT INTO "{table}State" ("version", "projectId", "name", {slug_column}"color", "order", "is{state}State")
                       VALUES (1, '{project}', '{state}', {slug}'#dc2626', {order}, true);"#
                ));
            }
        }
        run_sql(&self.pool, rows).await?;
        let owns = json!({
            "projectId": project, "teamId": team, "permission": "ProjectOwner",
            "isBlockPermission": false,
        });
        self.create_row("TeamPermission", owns).await?;
        Ok(project)
    }

    /// Takes `person` out of every team of another project.
    async fn leaves(&self, person: Uuid, project: Uuid) -> TestResult {
        let leave = format!(
            r#"DELETE FROM "TeamMember" WHERE "userId" = '{person}' AND "projectId" = '{project}'"#
        );
        run_sql(&self.pool, leave).await
    }

    /// An incident of another project, whose channel is `channel`.
    async fn incident_with_channel(&self, project: Uuid, channel: &Value) -> TestResult {
        let severity: Uuid =
            sqlx::query_scalar(r#"SELECT "_id" FROM "IncidentSeverity" WHERE "projectId" = $1"#)
                .bind(project)
                .fetch_one(&self.pool)
                .await?;
        let incident = json!({
            "projectId": project, "title": "Search is slow", "incidentSeverityId": severity,
        });
        let incident = self.create_row("Incident", incident).await?;
        self.give_channel(Kind::Incident, incident, channel).await
    }

    /// The project of the record called `title`, once it is there.
    async fn project_of(&self, table: &str, title: &str) -> TestResult<Uuid> {
        let id = self.record_called(table, title).await?;
        let find = format!(r#"SELECT "projectId" FROM "{table}" WHERE "_id" = $1"#);
        let project = sqlx::query_scalar(sqlx::AssertSqlSafe(find)).bind(id);
        Ok(project.fetch_one(&self.pool).await?)
    }
}

impl Chat {
    /// Another project the workspace is connected to, with these people's accounts.
    async fn another_project(&self, name: &str, people: &[(Uuid, &str)]) -> TestResult<Uuid> {
        let ids: Vec<Uuid> = people.iter().map(|(person, _)| *person).collect();
        let project = self.on_call.another_project(name, &ids).await?;
        self.connect_project(project).await?;
        for (person, account) in people {
            self.connect_in(project, *person, account).await?;
        }
        Ok(project)
    }

    /// The form that opens when Ada presses "Declare incident" on her Home.
    async fn declares_from(&self, home: &Value) -> TestResult<Form> {
        let declare = press_on(home, "U0ADA", buttons(home)[0]);
        self.window_for(self.interacts(&declare)).await
    }
}

impl Teams {
    /// Another project the organization is connected to, with these people's accounts.
    async fn another_project(&self, name: &str, people: &[Uuid]) -> TestResult<Uuid> {
        let project = self.on_call.another_project(name, people).await?;
        self.connect_project(project).await?;
        for person in people {
            self.connect_in(project, *person).await?;
        }
        Ok(project)
    }

    /// The newest card in `place`.
    fn newest(&self, place: Place) -> TestResult<Value> {
        Ok(self.microsoft.cards_in(place).pop().ok_or("no card")?)
    }
}

/// The menu of a Home in Slack that switches it to another project.
fn project_menu(home: &Value) -> Option<&Value> {
    let blocks = home["blocks"].as_array().into_iter().flatten();
    let mut menus = blocks.filter_map(|block| block.get("accessory"));
    menus.find(|menu| menu["placeholder"]["text"] == "Switch project")
}

/// What the form that declares an incident is sent with.
fn an_incident() -> Value {
    json!({ "incidentTitle": "Checkout is down", "incidentDescription": "Nobody can pay." })
}

/// Whoever is in several of the projects is asked which one a command is for, with a button for
/// each. It goes on in the one they choose, once.
#[tokio::test]
async fn a_command_in_slack_goes_on_in_the_project_that_is_chosen() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let staging = chat.another_project("Staging", &[(ADA, "U0ADA")]).await?;

    let typed = chat.command("U0ADA", OPS, "incident Checkout is down");
    let asked = chat.answer_to(typed).await?;
    assert_eq!(asked["response_type"], "ephemeral");
    assert_eq!(said(&asked), ASKED_IN_SLACK);
    assert_eq!(titles(&asked), ["Acme", "Staging"]);
    assert_eq!(
        asked["text"],
        "Which project is this for: Acme or Staging? This Slack workspace is connected to more than one OneUptime project."
    );
    assert!(chat.slack.sent("views.open").is_empty());

    let chosen = chat.press("U0ADA", OPS, &asked, "Staging");
    let form = chat.window_for(chosen).await?;
    assert_eq!(form.written_in("incidentTitle")?, "Checkout is down");
    assert_eq!(form.choices("incidentSeverity")?, ["Urgent"]);
    let ahead = chat.sent("/answers", 2).await?;
    assert_eq!(ahead[1]["replace_original"], true);
    assert_eq!(said(&ahead[1]), "Going ahead in Staging.");

    // It is chosen once.
    let again = chat.press("U0ADA", OPS, &asked, "Acme");
    let again = chat.answer_to(again).await?;
    assert_eq!(
        said(&again),
        "This choice has expired, or was already made. Please try again."
    );
    assert_eq!(chat.slack.sent("views.open").len(), 1);

    let mut fields = an_incident();
    fields["incidentSeverity"] = json!("Urgent");
    let sent = form.filled_in("U0ADA", &fields)?;
    assert_eq!(chat.interacts(&sent).await?, closed());
    let project = chat.on_call.project_of("Incident", "Checkout is down");
    assert_eq!(project.await?, staging);
    chat.message(OPS, "✅ Incident #1 created successfully.")
        .await?;
    Ok(())
}

/// Whoever is in one of the projects means that one. Whoever is in none of them is told where
/// to connect their account: no button could know in which.
#[tokio::test]
async fn who_is_in_one_project_is_not_asked_in_slack() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    chat.another_project("Staging", &[(ADA, "U0ADA")]).await?;
    let typed = chat.command("U0BOB", OPS, "incident");
    let form = chat.window_for(typed).await?;
    assert_eq!(form.choices("incidentSeverity")?, ["Critical", "Low"]);

    let told = chat.answer_to(chat.command("U0FAY", OPS, "oncall")).await?;
    assert_eq!(
        said(&told),
        "This Slack workspace is connected to more than one OneUptime project, and your Slack account isn't connected in any of them yet. In OneUptime, open the project you use and connect your account under User Settings → Workspace → Slack, then try again."
    );
    assert_eq!(titles(&told), [""; 0]);
    Ok(())
}

/// The channel of a record tells its project, and so does one that only one of the projects
/// posts to.
#[tokio::test]
async fn a_channel_in_slack_tells_its_project() -> TestResult {
    const ANNOUNCEMENTS: &str = "C0ANNOUNCE";
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let staging = chat.another_project("Staging", &[(ADA, "U0ADA")]).await?;
    w.on_call_now("Nightly", BOB).await?;
    w.incident_with_channel(staging, &channel_of_record(WAR_ROOM))
        .await?;
    let posted = format!(
        r#"INSERT INTO "WorkspaceNotificationLog" ("version", "projectId", "workspaceType", "channelId", "status")
           VALUES (1, '{PROJECT}', 'Slack', '{ANNOUNCEMENTS}', 'Success');"#
    );
    run_sql(&w.pool, posted).await?;
    for (channel, told) in [
        (WAR_ROOM, "👥 No on-call schedules yet."),
        (ANNOUNCEMENTS, "👥 On call now\n• Nightly: Bob Kahn."),
        (OPS, ASKED_IN_SLACK),
    ] {
        let typed = chat.command("U0ADA", channel, "oncall");
        let answer = said(&chat.answer_to(typed).await?);
        assert!(answer.starts_with(told), "{channel}: {answer}");
    }
    Ok(())
}

/// A form is sent in the project it was opened for, whatever the workspace is connected to by
/// then.
#[tokio::test]
async fn a_form_in_slack_is_sent_in_the_project_it_was_opened_for() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let incident = chat.window_for(chat.command("U0ADA", OPS, "incident"));
    let incident = incident.await?;
    let page = chat.window_for(chat.command("U0ADA", OPS, "page")).await?;
    chat.another_project("Staging", &[(ADA, "U0ADA"), (BOB, "U0BOB")])
        .await?;

    let mut fields = an_incident();
    fields["incidentSeverity"] = json!("Low");
    let sent = incident.filled_in("U0ADA", &fields)?;
    assert_eq!(chat.interacts(&sent).await?, closed());
    let project = w.project_of("Incident", "Checkout is down").await?;
    assert_eq!(project, PROJECT);
    chat.submit(&page, &["Bob Kahn"], "The queue is long")
        .await?;
    let project = w.project_of("Alert", "The queue is long").await?;
    assert_eq!(project, PROJECT);
    w.settle().await;
    Ok(())
}

/// Where there is no message to answer beside, a window asks, and the form takes its place.
#[tokio::test]
async fn a_shortcut_in_slack_asks_in_a_window() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    chat.another_project("Staging", &[(ADA, "U0ADA")]).await?;
    let picked = shortcut("U0ADA", &json!("/incident"));
    let asked = chat.window_for(chat.interacts(&picked)).await?;
    assert_eq!(asked.title(), "OneUptime");
    assert_eq!(said(&asked.0), ASKED_IN_SLACK);
    assert_eq!(titles(&asked.0), ["Acme", "Staging"]);

    let mut window = asked.0.clone();
    window["id"] = json!("V0ASKED");
    let pressed = press_on(&window, "U0ADA", buttons(&asked.0)[1]);
    chat.interacts(&pressed).await?;
    let put = chat.sent("views.update", 1).await?;
    assert_eq!(put[0]["view_id"], "V0ASKED");
    let form = Form(put[0]["view"].clone());
    assert_eq!(form.choices("incidentSeverity")?, ["Urgent"]);
    assert_eq!(chat.slack.sent("views.open").len(), 1);
    Ok(())
}

/// A question is answered in the project that is chosen for it, and so is what the same person
/// asks next in its thread.
#[tokio::test]
async fn a_thread_in_slack_keeps_the_project_that_was_chosen() -> TestResult {
    const THREAD: &str = "1700000001.000001";
    let ai = Oracle::default();
    let answers: Arc<dyn ChatAiAnswerer> = Arc::new(ai.clone());
    let chat = Chat::on_a_server_with("everything", Some(answers)).await?;
    let chat = &ou_testkit::or_skip!(chat);
    let staging = chat.another_project("Staging", &[(ADA, "U0ADA")]).await?;
    let mention = |ts: &str, question: &str| {
        json!({
            "type": "app_mention", "user": "U0ADA", "channel": OPS, "ts": ts,
            "text": format!("<@U0BOT> {question}"),
        })
    };
    let answered = |count: usize| {
        until("the answers in the thread", move || async move {
            let posted = chat.slack.sent("chat.postMessage");
            let answers = posted.iter().filter(|message| {
                message["thread_ts"] == THREAD && message["text"] == "All is well."
            });
            Ok((answers.count() >= count).then_some(()))
        })
    };

    chat.event(&mention(THREAD, "which monitors are down?"))
        .await?;
    let asked = chat.sent("chat.postEphemeral", 1).await?;
    assert_eq!(
        (&asked[0]["channel"], &asked[0]["user"]),
        (&json!(OPS), &json!("U0ADA"))
    );
    assert_eq!(said(&asked[0]), ASKED_IN_SLACK);
    chat.press("U0ADA", OPS, &asked[0], "Staging").await?;
    answered(1).await?;

    let mut next = mention("1700000001.000002", "since when?");
    next["thread_ts"] = json!(THREAD);
    chat.event(&next).await?;
    answered(2).await?;
    let of = |project: Uuid, question: &str| (project, question.to_string());
    assert_eq!(
        ai.asked(),
        [
            of(staging, "which monitors are down?"),
            of(staging, "since when?")
        ]
    );
    assert_eq!(chat.slack.sent("chat.postEphemeral").len(), 1);

    // Another conversation may be about another project.
    let typed = chat.command("U0ADA", OPS, "which monitors are down?");
    let asked = chat.answer_to(typed).await?;
    assert_eq!(said(&asked), ASKED_IN_SLACK);
    let told = chat.slack.sent("/answers").len();
    chat.press("U0ADA", OPS, &asked, "Acme").await?;
    // The question says where it went on, and the answer follows.
    let told = chat.sent("/answers", told + 2).await?;
    let answer = told.iter().find(|told| told["text"] == "All is well.");
    let answer = answer.ok_or_else(|| format!("{told:?}"))?;
    assert_eq!(answer["response_type"], "in_channel");
    assert_eq!(
        ai.asked().last(),
        Some(&of(PROJECT, "which monitors are down?"))
    );
    Ok(())
}

/// The buttons of a Home tab act in the project it shows.
#[tokio::test]
async fn a_home_in_slack_acts_in_the_project_it_shows() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    chat.another_project("Staging", &[(ADA, "U0ADA")]).await?;
    let home = chat.home_of("U0ADA").await?;
    let shows = said(&home);
    assert!(
        shows.contains("Here's what is happening in Acme."),
        "{shows}"
    );
    let menu = project_menu(&home).ok_or("nothing switches the project")?;
    let mut switch = menu.clone();
    let form = chat.declares_from(&home).await?;
    assert_eq!(form.choices("incidentSeverity")?, ["Critical", "Low"]);

    switch["selected_option"] = switch["options"][0].clone();
    chat.interacts(&press_on(&home, "U0ADA", &switch)).await?;
    let drawn = chat.sent("views.publish", 2).await?;
    let home = drawn[1]["view"].clone();
    let shows = said(&home);
    assert!(
        shows.contains("Here's what is happening in Staging."),
        "{shows}"
    );
    let form = chat.declares_from(&home).await?;
    assert_eq!(form.choices("incidentSeverity")?, ["Urgent"]);
    Ok(())
}

/// A Home is not switched to a project that whoever presses has left since it was drawn. It says
/// so, goes on showing theirs, and offers the other no more.
#[tokio::test]
async fn a_home_in_slack_is_not_switched_to_a_project_somebody_left() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let staging = chat.another_project("Staging", &[(ADA, "U0ADA")]).await?;
    let home = chat.home_of("U0ADA").await?;
    let menu = project_menu(&home).ok_or("nothing switches the project")?;
    let mut switch = menu.clone();
    switch["selected_option"] = switch["options"][0].clone();
    chat.on_call.leaves(ADA, staging).await?;
    chat.interacts(&press_on(&home, "U0ADA", &switch)).await?;
    let drawn = chat.sent("views.publish", 2).await?;
    let home = &drawn[1]["view"];
    let shows = said(home);
    for line in [
        "⚠️ You can't switch to that project: you're no longer a member of it, or your Slack account isn't connected there.",
        "Here's what is happening in Acme.",
    ] {
        assert!(shows.contains(line), "{shows}");
    }
    assert_eq!(project_menu(home), None);
    Ok(())
}

/// The bot asks in Microsoft Teams too. In a channel everybody sees the question, and only
/// whoever asked can choose.
#[tokio::test]
async fn a_command_in_teams_goes_on_in_the_project_that_is_chosen() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let staging = teams.another_project("Staging", &[ADA, BOB]).await?;
    let place = teams_world::OPS;
    let asked = teams.ask(ADA, place, "incident Checkout is down").await?;
    assert_eq!(told(&asked), ASKED_IN_TEAMS);
    assert_eq!(teams_world::buttons(&asked), ["Acme", "Staging"]);

    let choose = |person: Uuid| teams.press(person, place, &asked, ("Staging", json!({})));
    choose(BOB).await?;
    assert_eq!(
        told(&teams.newest(place)?),
        "Only the person who asked can choose which project this is for."
    );
    choose(ADA).await?;
    let form = teams.form_with(place, "incidentTitle")?;
    let title = field(&form, "incidentTitle").map(|title| title["value"].clone());
    assert_eq!(title, Some(json!("Checkout is down")));
    assert_eq!(offers(&form, "incidentSeverity"), ["Urgent"]);
    let shown = teams.microsoft.cards_in(place);
    assert_eq!(told(&shown[0]), "Going ahead in Staging.");
    choose(ADA).await?;
    assert_eq!(
        told(&teams.newest(place)?),
        "This choice has expired or was already made. Ask again to choose a project."
    );

    let mut sent = an_incident();
    let severity = field(&form, "incidentSeverity").ok_or("no severity")?;
    sent["incidentSeverity"] = severity["choices"][0]["value"].clone();
    teams
        .press(ADA, place, &form, ("Create Incident", sent))
        .await?;
    let project = teams.on_call.project_of("Incident", "Checkout is down");
    assert_eq!(project.await?, staging);
    Ok(())
}

/// The channel of a record tells its project in Microsoft Teams too, and whoever is in one of
/// the projects means that one.
#[tokio::test]
async fn a_channel_in_teams_tells_its_project() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    let staging = teams.another_project("Staging", &[ADA]).await?;
    w.on_call_now("Nightly", BOB).await?;
    w.incident_with_channel(staging, &channel_of(teams_world::WAR_ROOM))
        .await?;
    let none = teams.ask(ADA, teams_world::WAR_ROOM, "oncall").await?;
    assert!(
        told(&none).starts_with("👥 No on-call schedules yet."),
        "{none}"
    );
    let on_call = teams.ask(BOB, teams_world::OPS, "oncall").await?;
    assert!(told(&on_call).contains("- Nightly: Bob Kahn"), "{on_call}");
    let asked = teams.ask(ADA, teams_world::OPS, "oncall").await?;
    assert_eq!(told(&asked), ASKED_IN_TEAMS);
    Ok(())
}

/// A card is for the project it was drawn for, whatever the organization is connected to by
/// the time somebody presses its button.
#[tokio::test]
async fn a_card_in_teams_is_for_the_project_it_was_drawn_for() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let (w, place, own) = (&teams.on_call, teams_world::OPS, teams_world::OWN_CHAT);
    let incident = teams.ask(ADA, place, "incident").await?;
    let page = teams.ask(ADA, place, "page").await?;
    let home = teams.ask(ADA, own, "home").await?;
    teams.another_project("Staging", &[ADA, BOB]).await?;

    let mut sent = an_incident();
    let severity = field(&incident, "incidentSeverity").ok_or("no severity")?;
    sent["incidentSeverity"] = severity["choices"][0]["value"].clone();
    teams
        .press(ADA, place, &incident, ("Create Incident", sent))
        .await?;
    let project = w.project_of("Incident", "Checkout is down").await?;
    assert_eq!(project, PROJECT);
    teams
        .submit(
            ADA,
            place,
            &page,
            (&["Person · Bob Kahn"], "The queue is long"),
        )
        .await?;
    let project = w.project_of("Alert", "The queue is long").await?;
    assert_eq!(project, PROJECT);
    teams
        .press(ADA, own, &home, ("🚨 Declare incident", json!({})))
        .await?;
    let form = teams.form_with(own, "incidentTitle")?;
    assert_eq!(offers(&form, "incidentSeverity"), ["Critical", "Low"]);
    w.settle().await;
    Ok(())
}

/// A Home in Microsoft Teams shows one project, acts there, and is switched to another: to the
/// only other one with a button, else with a list. It stays switched.
#[tokio::test]
async fn a_home_in_teams_is_switched_to_another_project() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let own = teams_world::OWN_CHAT;
    let shows = |home: &Value, project: &str, first: &str| {
        let says = teams_world::said(home);
        let line = format!("Here's what is happening in {project}.");
        assert!(says.contains(&line), "{line}\n{says}");
        assert_eq!(teams_world::buttons(home)[0], first);
    };
    teams.another_project("Staging", &[ADA]).await?;
    let home = teams.ask(ADA, own, "home").await?;
    shows(&home, "Acme", "Switch to Staging");
    teams
        .press(ADA, own, &home, ("Switch to Staging", json!({})))
        .await?;
    // It takes the place of the one that was pressed.
    let shown = teams.microsoft.cards_in(own);
    let [home] = &shown[..] else {
        return Err(format!("{shown:?}").into());
    };
    shows(home, "Staging", "Switch to Acme");
    teams
        .press(ADA, own, home, ("🚨 Declare incident", json!({})))
        .await?;
    let form = teams.form_with(own, "incidentTitle")?;
    assert_eq!(offers(&form, "incidentSeverity"), ["Urgent"]);

    let sandbox = teams.another_project("Sandbox", &[ADA]).await?;
    let home = teams.ask(ADA, own, "home").await?;
    shows(&home, "Staging", "Switch");
    let picked = json!({ "actionValue": sandbox });
    teams.press(ADA, own, &home, ("Switch", picked)).await?;
    let home = teams.ask(ADA, own, "home").await?;
    shows(&home, "Sandbox", "Switch");
    Ok(())
}

/// In Microsoft Teams too, a Home stays in the project it shows for whoever has left the other.
#[tokio::test]
async fn a_home_in_teams_is_not_switched_to_a_project_somebody_left() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let own = teams_world::OWN_CHAT;
    let staging = teams.another_project("Staging", &[ADA]).await?;
    let home = teams.ask(ADA, own, "home").await?;
    teams.on_call.leaves(ADA, staging).await?;
    let switch = "Switch to Staging";
    teams.press(ADA, own, &home, (switch, json!({}))).await?;
    let shown = teams.microsoft.cards_in(own);
    let [home] = &shown[..] else {
        return Err(format!("{shown:?}").into());
    };
    let says = teams_world::said(home);
    for line in [
        "⚠️ You can't switch to that project: you're no longer a member of it, or your Microsoft Teams account isn't connected there.",
        "Here's what is happening in Acme.",
    ] {
        assert!(says.contains(line), "{says}");
    }
    let buttons = teams_world::buttons(home);
    assert!(!buttons.contains(&switch), "{buttons:?}");
    Ok(())
}

/// A chat with the bot keeps the project that was chosen for a question, says so under each
/// answer, and asks the last question again in another project.
#[tokio::test]
async fn a_question_in_teams_is_asked_again_in_another_project() -> TestResult {
    const BOBS_CHAT: Place = Place::Chat("a:bob-and-the-bot", "personal");
    let ai = Oracle::default();
    let answers: Arc<dyn ChatAiAnswerer> = Arc::new(ai.clone());
    let teams = Teams::on_a_server_with("everything", Some(answers)).await?;
    let teams = &ou_testkit::or_skip!(teams);
    let own = teams_world::OWN_CHAT;
    let staging = teams.another_project("Staging", &[ADA]).await?;
    let ask = |person: Uuid, place: Place, typed: &str| {
        let message = teams.message(person, place, typed, &[]);
        async move { teams.deliver(&message).await }
    };
    // Each is answered behind the request that brought it.
    let card = |place: Place, count: usize| {
        until("a card", move || async move {
            let cards = teams.microsoft.cards_in(place);
            Ok(cards.get(count - 1).cloned())
        })
    };
    let answer = |count: usize| {
        until("an answer", move || async move {
            Ok(teams.microsoft.answers_in(own).get(count - 1).cloned())
        })
    };

    ask(ADA, own, "why is checkout slow?").await?;
    let asked = card(own, 1).await?;
    assert_eq!(told(&asked), ASKED_IN_TEAMS);
    teams
        .press(ADA, own, &asked, ("Staging", json!({})))
        .await?;
    let first = answer(1).await?;
    let text = first["text"].as_str().unwrap_or_default();
    let note = "\n\n_Answered in **Staging**, the project you chose for this conversation._\n\n";
    assert!(
        text.starts_with("All is well.") && text.contains(note),
        "{text}"
    );
    let elsewhere = "Ask in another project";
    assert_eq!(first["suggestedActions"]["actions"][0]["value"], elsewhere);
    ask(ADA, own, "since when?").await?;
    answer(2).await?;

    // There is one other, and then there are two.
    ask(ADA, own, elsewhere).await?;
    answer(3).await?;
    let sandbox = teams.another_project("Sandbox", &[ADA]).await?;
    ask(ADA, own, elsewhere).await?;
    let asked = card(own, 2).await?;
    assert_eq!(
        told(&asked),
        "Which project should I ask it in?\n\nYou asked \"since when?\" in Acme."
    );
    assert_eq!(teams_world::buttons(&asked), ["Staging", "Sandbox"]);
    teams
        .press(ADA, own, &asked, ("Sandbox", json!({})))
        .await?;
    answer(4).await?;
    let of = |project: Uuid, question: &str| (project, question.to_string());
    assert_eq!(
        ai.asked(),
        [
            of(staging, "why is checkout slow?"),
            of(staging, "since when?"),
            of(PROJECT, "since when?"),
            of(sandbox, "since when?"),
        ]
    );

    ask(ADA, teams_world::OPS, elsewhere).await?;
    let none = told(&card(teams_world::OPS, 1).await?);
    assert!(
        none.starts_with("There's no recent question of yours here"),
        "{none}"
    );
    ask(BOB, BOBS_CHAT, elsewhere).await?;
    let nowhere = told(&card(BOBS_CHAT, 1).await?);
    assert!(
        nowhere.starts_with("You're not a member of another project"),
        "{nowhere}"
    );
    Ok(())
}
