//! What people ask OneUptime for in Slack, from the request Slack sends to what it is asked to
//! show and what is done (#16941): the forms that declare an incident and plan maintenance, an
//! incident by its number, who is on call, the app's shortcuts, its Home tab and its hellos.
//! Pages have tests of their own (`chat_pages_pg`).

use std::future::Future;

use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::chat_pages_pg::{said, until, Chat, Form, OPS, SERVER, WORKSPACE};
use crate::on_call_world::{
    run_sql, Kind, OnCallWorld, Severity, State, TestResult, ADA, BOB, EVE, PROJECT,
};

/// What an installation makes its Slack app from.
const MANIFEST: &str = include_str!("../../../ou-domain-platform/src/slack_app_manifest.json");
pub(crate) const WAR_ROOM: &str = "C0WARROOM";

impl Form {
    pub(crate) fn field(&self, name: &str) -> TestResult<&Value> {
        let field = self.fields().find(|field| field["block_id"] == name);
        Ok(field.ok_or_else(|| format!("no {name} in {}", self.0))?)
    }

    /// The titles of what a field offers.
    pub(crate) fn choices(&self, name: &str) -> TestResult<Vec<&str>> {
        let choices = self.field(name)?.pointer("/element/options");
        let choices = choices.and_then(Value::as_array).into_iter().flatten();
        Ok(choices
            .filter_map(|choice| choice.pointer("/text/text")?.as_str())
            .collect())
    }

    /// What is written in a field as the form opens.
    pub(crate) fn written_in(&self, name: &str) -> TestResult<&Value> {
        Ok(&self.field(name)?["element"]["initial_value"])
    }

    pub(crate) fn title(&self) -> &str {
        self.0["title"]["text"].as_str().unwrap_or_default()
    }

    /// The form as Slack sends it once `account` filled in `fields`, by name: a text, a day, a
    /// moment, the title of a choice or of several, or what a search found. The rest is left as it
    /// was.
    pub(crate) fn filled_in(&self, account: &str, fields: &Value) -> TestResult<Value> {
        let mut values = Map::new();
        for field in self.fields() {
            let name = field["block_id"].as_str().ok_or("a field with no name")?;
            let (element, filled_in) = (&field["element"], &fields[name]);
            let choice = |title: &Value| {
                let mut choices = element["options"].as_array().into_iter().flatten();
                let choice = choices.find(|choice| choice["text"]["text"] == *title);
                choice
                    .cloned()
                    .ok_or_else(|| format!("{name} does not offer {title}"))
            };
            let or_as_opened = |opened_with: &str| match filled_in {
                Value::Null => element[opened_with].clone(),
                filled_in => filled_in.clone(),
            };
            let value = match (element["type"].as_str(), filled_in) {
                (Some("plain_text_input" | "number_input"), _) => {
                    json!({ "value": or_as_opened("initial_value") })
                }
                (Some("datepicker"), _) => json!({ "selected_date": or_as_opened("initial_date") }),
                (Some("datetimepicker"), _) => {
                    json!({ "selected_date_time": or_as_opened("initial_date_time") })
                }
                (Some("static_select"), Value::Null) => {
                    json!({ "selected_option": element["initial_option"] })
                }
                (Some("static_select"), title) => json!({ "selected_option": choice(title)? }),
                (Some("multi_external_select"), Value::Array(found)) => {
                    json!({ "selected_options": found })
                }
                (_, Value::Array(titles)) => {
                    let picked: Result<Vec<Value>, String> = titles.iter().map(choice).collect();
                    json!({ "selected_options": picked? })
                }
                _ => {
                    let picked = element["initial_options"].as_array().cloned();
                    json!({ "selected_options": picked.unwrap_or_default() })
                }
            };
            values.insert(name.to_string(), json!({ name: value }));
        }
        Ok(self.sent_with(account, &values))
    }
}

/// The buttons of a message, of a window or of the Home tab.
pub(crate) fn buttons(shown: &Value) -> Vec<&Value> {
    let blocks = shown["blocks"].as_array().into_iter().flatten();
    blocks
        .filter(|block| block["type"] == "actions")
        .filter_map(|block| block["elements"].as_array())
        .flatten()
        .collect()
}

/// What they say.
pub(crate) fn titles(shown: &Value) -> Vec<&str> {
    let buttons = buttons(shown).into_iter();
    buttons
        .filter_map(|button| button.pointer("/text/text")?.as_str())
        .collect()
}

/// `account` picks a shortcut of the app's.
pub(crate) fn shortcut(account: &str, callback_id: &Value) -> Value {
    json!({
        "type": "shortcut",
        "team": { "id": WORKSPACE },
        "user": { "id": account },
        "callback_id": callback_id,
        "trigger_id": "the-trigger",
    })
}

/// `account` presses a button of their Home tab, or of a window.
pub(crate) fn press_on(home: &Value, account: &str, button: &Value) -> Value {
    json!({
        "type": "block_actions",
        "team": { "id": WORKSPACE },
        "user": { "id": account },
        "container": { "type": "view" },
        "view": home,
        "trigger_id": "the-trigger",
        "actions": [button],
    })
}

impl Chat {
    /// Sends what somebody pressed, picked or filled in. What Slack does with the answer.
    pub(crate) async fn interacts(&self, payload: &Value) -> TestResult<Value> {
        self.posts("/api/slack/interactive", payload).await
    }

    /// Sends `payload` as Slack does, in the field of a form.
    async fn posts(&self, path: &str, payload: &Value) -> TestResult<Value> {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("payload", &payload.to_string())
            .finish();
        let form = "application/x-www-form-urlencoded";
        self.sends(path, form, body).await
    }

    /// Something happened in Slack.
    pub(crate) async fn event(&self, event: &Value) -> TestResult {
        let event = json!({ "type": "event_callback", "team_id": WORKSPACE, "event": event });
        self.sends("/api/slack/events", "application/json", event.to_string())
            .await?;
        Ok(())
    }

    /// What whoever `asked` is shown at the request's own address.
    pub(crate) async fn answer_to<A>(&self, asked: A) -> TestResult<Value>
    where
        A: Future<Output = TestResult<Value>>,
    {
        let count = self.slack.sent("/answers").len() + 1;
        asked.await?;
        let mut answers = self.sent("/answers", count).await?;
        Ok(answers.pop().ok_or("no answer")?)
    }

    /// The window that opens for whoever `asked`.
    pub(crate) async fn window_for<A>(&self, asked: A) -> TestResult<Form>
    where
        A: Future<Output = TestResult<Value>>,
    {
        let count = self.slack.sent("views.open").len() + 1;
        asked.await?;
        self.form(count).await
    }

    /// `account` presses the button that says `title` on a message in `channel`.
    pub(crate) async fn press(
        &self,
        account: &str,
        channel: &str,
        shown: &Value,
        title: &str,
    ) -> TestResult<Value> {
        let mut buttons = buttons(shown).into_iter();
        let button = buttons
            .find(|button| button["text"]["text"] == title)
            .ok_or_else(|| format!("no {title} on {shown}"))?;
        self.presses(account, channel, button, true).await
    }

    /// `account` presses `button` on a message in `channel`, which `is_private` when nobody else
    /// sees it.
    pub(crate) async fn presses(
        &self,
        account: &str,
        channel: &str,
        button: &Value,
        is_private: bool,
    ) -> TestResult<Value> {
        let pressed = json!({
            "type": "block_actions",
            "team": { "id": WORKSPACE },
            "user": { "id": account },
            "channel": { "id": channel, "name": "ops" },
            "container": { "type": "message", "channel_id": channel, "is_ephemeral": is_private },
            "response_url": self.answers,
            "trigger_id": "the-trigger",
            "actions": [button],
        });
        let answered = self.interacts(&pressed).await?;
        ou_notifications::router::finish_slack_background_actions().await;
        Ok(answered)
    }

    /// The Home tab of `account`, as it is drawn when they open it.
    pub(crate) async fn home_of(&self, account: &str) -> TestResult<Value> {
        let count = self.slack.sent("views.publish").len() + 1;
        let opened = json!({
            "type": "app_home_opened", "user": account, "channel": "D0", "tab": "home",
        });
        self.event(&opened).await?;
        let drawn = self.sent("views.publish", count).await?;
        let drawn = drawn.last().ok_or("no Home")?;
        assert_eq!(drawn["user_id"], account);
        Ok(drawn["view"].clone())
    }

    /// The message in `channel` that starts with `start`, once it is there.
    pub(crate) async fn message(&self, channel: &str, start: &str) -> TestResult<String> {
        until(&format!("{start} in {channel}"), || async {
            let mut shown = self.slack.shown_in(channel).into_iter();
            Ok(shown.find(|message| message.starts_with(start)))
        })
        .await
    }
}

impl OnCallWorld {
    /// The record called `title`, once it is there.
    pub(crate) async fn record_called(&self, table: &str, title: &str) -> TestResult<Uuid> {
        until(&format!("the {table} {title}"), || async {
            let find = format!(r#"SELECT "_id" FROM "{table}" WHERE "title" = $1"#);
            let id = sqlx::query_scalar(sqlx::AssertSqlSafe(find)).bind(title);
            Ok(id.fetch_optional(&self.pool).await?)
        })
        .await
    }

    /// A monitor that works, the status of one that does not, and a label.
    pub(crate) async fn monitor_status_and_label(&self) -> TestResult<[Uuid; 3]> {
        let [monitor, works, offline, label] = [(); 4].map(|()| Uuid::new_v4());
        let rows = format!(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState")
               VALUES ('{works}', 1, '{PROJECT}', 'Operational', 'operational', '#16a34a', 1, true, false),
                      ('{offline}', 1, '{PROJECT}', 'Offline', 'offline', '#dc2626', 2, false, true);
               INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
               VALUES ('{monitor}', 1, '{PROJECT}', 'Checkout API', 'checkout-api', 'Website', '{works}');
               INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
               VALUES ('{label}', 1, '{PROJECT}', 'checkout', 'checkout', '#2563eb');"#
        );
        run_sql(&self.pool, rows).await?;
        Ok([monitor, offline, label])
    }

    pub(crate) async fn delete_monitor(&self, monitor: Uuid) -> TestResult {
        let delete =
            format!(r#"UPDATE "Monitor" SET "deletedAt" = NOW() WHERE "_id" = '{monitor}'"#);
        run_sql(&self.pool, delete).await
    }
}

/// What the sender of a form is told that could not do `what`, as something picked in it is gone.
pub(crate) fn pick_it_again(what: &str) -> String {
    format!("Could not {what}: One of the values you picked (a monitor, label, on-call policy, severity or status) is not available in this project any more. Please pick it again.")
}

/// A channel as a record keeps the ones it posts to.
pub(crate) fn channel_of_record(channel: &str) -> Value {
    json!({ "id": channel, "name": "its-channel", "workspaceType": "Slack" })
}

/// What closes a form that was sent.
pub(crate) fn closed() -> Value {
    json!({ "response_action": "clear" })
}

/// `incident` with a title opens the form that declares one, which asks what the Dashboard does.
/// Sent, it is declared as whoever sent it, with all they picked, and the policy they picked
/// pages.
#[tokio::test]
async fn an_incident_is_declared_from_the_form_and_its_policy_pages() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let [monitor, offline, label] = w.monitor_status_and_label().await?;
    let service = json!({ "projectId": PROJECT, "name": "payments" });
    let service = w.create_row("Service", service).await?;
    w.policy("Primary", &[(&[BOB], 5)]).await?;

    let typed = chat.command("U0ADA", OPS, "incident   Checkout is  down");
    let form = chat.window_for(typed).await?;
    assert_eq!(
        form.labels(),
        [
            "Incident Title",
            "Incident Description",
            "Incident Severity",
            "Affected Resources",
            "Monitors",
            "Change Monitor Status to",
            "Status Page Subscribers",
            "Execute On-Call Policies",
            "Labels",
        ]
    );
    assert_eq!(form.written_in("incidentTitle")?, "Checkout is down");
    for (field, offered) in [
        ("incidentSeverity", &["Critical", "Low"][..]),
        ("incidentMonitors", &["Checkout API"]),
        ("monitorStatus", &["Operational", "Offline"]),
        ("onCallDutyPolicies", &["Primary"]),
        ("labels", &["checkout"]),
    ] {
        assert_eq!(form.choices(field)?, offered, "{field}");
    }
    // Slack asks for the resources while somebody types.
    let typed = json!({
        "type": "block_suggestion",
        "team": { "id": WORKSPACE },
        "user": { "id": "U0ADA" },
        "view": form.0,
        "action_id": "affectedResources",
        "value": "paym",
    });
    let found = chat.posts("/api/slack/options-load", &typed).await?;
    let payments = json!({
        "text": { "type": "plain_text", "text": "payments (Service)" },
        "value": format!("Service:{service}"),
    });
    assert_eq!(found, json!({ "options": [payments] }));

    let fields = json!({
        "incidentDescription": "Nobody can pay.",
        "incidentSeverity": "Low",
        "affectedResources": [payments],
        "incidentMonitors": ["Checkout API"],
        "monitorStatus": "Offline",
        "notifyStatusPageSubscribers": [],
        "onCallDutyPolicies": ["Primary"],
        "labels": ["checkout"],
    });
    let sent = form.filled_in("U0ADA", &fields)?;
    assert_eq!(chat.interacts(&sent).await?, closed());
    let incident = w.record_called("Incident", "Checkout is down").await?;
    let declared: Value = sqlx::query_scalar(
        r#"SELECT jsonb_build_object(
               'description', "description", 'by', "createdByUserId",
               'severity', "incidentSeverityId", 'status', "changeMonitorStatusToId",
               'tells', "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated",
               'monitors', (SELECT jsonb_agg("monitorId") FROM "IncidentMonitor" WHERE "incidentId" = $1),
               'labels', (SELECT jsonb_agg("labelId") FROM "IncidentLabel" WHERE "incidentId" = $1),
               'services', (SELECT jsonb_agg("serviceId") FROM "IncidentService" WHERE "incidentId" = $1))
           FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(incident)
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(
        declared,
        json!({
            "description": "Nobody can pay.",
            "by": ADA,
            "severity": Kind::Incident.severity(Severity::Low),
            "status": offline,
            "tells": false,
            "monitors": [monitor],
            "labels": [label],
            "services": [service],
        })
    );

    // Its policy pages Bob.
    assert_eq!(w.paged(Kind::Incident, incident, 1).await?, ["Bob"]);
    let runs = w.runs(Kind::Incident, incident).await?;
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0].policy, "Primary");
    let mail = w.mail.sent();
    let [(person, subject)] = &mail[..] else {
        return Err(format!("{mail:?}").into());
    };
    assert_eq!(person, "bob");
    assert!(
        subject.starts_with("ACTION REQUIRED: ") && subject.contains("Checkout is down"),
        "{subject}"
    );

    // Everybody in the channel is told.
    let told = chat.message(OPS, "✅ Incident #1").await?;
    let created =
        "✅ Incident #1 created successfully. View incident\n\nLinked to payments (Service).";
    assert!(told.starts_with(created), "{told}");
    assert!(
        told.contains("Notify Status Page Subscribers was off."),
        "{told}"
    );
    Ok(())
}

/// In an alert's own channel an incident is declared from the alert, and is linked to it.
#[tokio::test]
async fn an_incident_declared_in_an_alerts_slack_channel_is_linked_to_it() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let alert = w.open_called(Kind::Alert, "Disk is full").await?;
    w.give_channel(Kind::Alert, alert, &channel_of_record(WAR_ROOM))
        .await?;

    let typed = chat.command("U0ADA", WAR_ROOM, "incident");
    let form = chat.window_for(typed).await?;
    assert_eq!(said(&form.0), "This incident will be linked to Alert #1.");
    assert_eq!(form.written_in("incidentTitle")?, "Disk is full");
    let fields = json!({
        "incidentDescription": "No order is saved.",
        "incidentSeverity": "Critical",
    });
    let sent = form.filled_in("U0ADA", &fields)?;
    assert_eq!(chat.interacts(&sent).await?, closed());
    let told = chat.message(WAR_ROOM, "✅ Incident #1").await?;
    assert!(told.contains("Linked to Alert #1."), "{told}");
    let linked: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT link."alertId", incident."title" FROM "IncidentAlert" link
           JOIN "Incident" incident ON incident."_id" = link."incidentId""#,
    )
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(linked, [(alert, "Disk is full".to_string())]);
    Ok(())
}

/// The alert is read again as its form is sent. One that became private, or that cannot be read,
/// makes its incident private: what the form started from is not for the whole project. One the
/// person may not read is not linked, and they are told so and nothing of the alert.
#[tokio::test]
async fn an_alert_is_read_again_as_its_incident_is_declared() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let guests = w.team("Guests", &[EVE]).await?;
    let member = json!({
        "projectId": PROJECT, "teamId": guests, "permission": "ProjectMember",
        "isBlockPermission": false,
    });
    w.create_row("TeamPermission", member).await?;
    chat.connect(EVE, "U0EVE").await?;
    let fields = json!({
        "incidentDescription": "No order is saved.",
        "incidentSeverity": "Critical",
    });
    // Its form, for an alert whose channel she opens it in.
    let form_of = async |title: &str, channel: &str| -> TestResult<(Uuid, Form)> {
        let alert = w.open_called(Kind::Alert, title).await?;
        w.give_channel(Kind::Alert, alert, &channel_of_record(channel))
            .await?;
        Ok((
            alert,
            chat.window_for(chat.command("U0EVE", channel, "incident"))
                .await?,
        ))
    };
    let declared = async |title: &str| -> TestResult<(bool, Vec<Uuid>)> {
        let incident = w.record_called("Incident", title).await?;
        let of_it = r#"SELECT "isPrivate", ARRAY(SELECT "alertId" FROM "IncidentAlert" WHERE "incidentId" = $1)
                       FROM "Incident" WHERE "_id" = $1"#;
        let row = sqlx::query_as(of_it).bind(incident);
        Ok(row.fetch_one(&w.pool).await?)
    };

    const HIDE: &str = r#"ALTER TABLE "Alert" RENAME COLUMN "isPrivate" TO "hidden""#;
    const SHOW: &str = r#"ALTER TABLE "Alert" RENAME COLUMN "hidden" TO "isPrivate""#;
    let may_not = "You do not have permission to link this alert to an incident:";
    for (number, title, meanwhile, afterwards, is_private, why) in [
        (
            1,
            "Became private",
            r#"UPDATE "Alert" SET "isPrivate" = TRUE"#,
            None,
            true,
            format!("{may_not} this alert is private, so only its owners, Project Owners and Project Admins can see it. Ask one of them to add you as an owner. Like the alert, it is private."),
        ),
        (
            2,
            "Is gone",
            r#"DELETE FROM "Alert""#,
            None,
            false,
            format!("{may_not} your access in this project does not include this alert. Ask a Project Admin for access to it."),
        ),
        (
            3,
            "Cannot be read",
            HIDE,
            Some(SHOW),
            true,
            "It could not be read just now. Like the alert, it is private.".to_string(),
        ),
    ] {
        let (_, form) = form_of(title, &format!("C0ALERT{number}")).await?;
        let linked = format!("This incident will be linked to Alert #{number}.");
        assert_eq!(said(&form.0), linked);
        let sent = form.filled_in("U0EVE", &fields)?;
        run_sql(&w.pool, meanwhile.to_string()).await?;
        assert_eq!(chat.interacts(&sent).await?, closed());
        let told = chat.whispered(number).await?;
        let not_linked = format!("The incident #{number} is not linked to this channel's alert.");
        assert_eq!(told.last(), Some(&format!("{not_linked} {why}")));
        assert_eq!(declared(title).await?, (is_private, Vec::new()), "{title}");
        if let Some(afterwards) = afterwards {
            run_sql(&w.pool, afterwards.to_string()).await?;
        }
    }

    // A private alert of hers is linked, and its incident is as private.
    let title = "Is hers";
    let alert = w.open_called(Kind::Alert, title).await?;
    w.change("Alert", alert, json!({ "isPrivate": true }))
        .await?;
    let owner = json!({ "projectId": PROJECT, "alertId": alert, "userId": EVE });
    w.create_row("AlertOwnerUser", owner).await?;
    w.give_channel(Kind::Alert, alert, &channel_of_record(WAR_ROOM))
        .await?;
    let typed = chat.command("U0EVE", WAR_ROOM, "incident");
    let form = chat.window_for(typed).await?;
    assert_eq!(
        said(&form.0),
        "This incident will be linked to Alert #4. Like the alert, it will be private."
    );
    let sent = form.filled_in("U0EVE", &fields)?;
    assert_eq!(chat.interacts(&sent).await?, closed());
    let told = chat.message(WAR_ROOM, "✅ Incident #4").await?;
    assert!(told.contains("Linked to Alert #4."), "{told}");
    assert_eq!(declared(title).await?, (true, vec![alert]));
    chat.whispered(3).await?;
    Ok(())
}

/// `incident` with a number shows that incident with its buttons, and alone the one whose
/// channel it is typed in.
#[tokio::test]
async fn an_incident_is_shown_by_its_number_and_in_its_slack_channel() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let prefix = r#"UPDATE "Project" SET "incidentNumberPrefix" = 'INC-'"#;
    run_sql(&w.pool, prefix.to_string()).await?;
    let incident = w.open(Kind::Incident, Severity::Critical, &[]).await?;
    w.give_channel(Kind::Incident, incident, &channel_of_record(WAR_ROOM))
        .await?;

    let named = "🚨 INC-1 · Checkout down\n\nSeverity: Critical · State: Created · Declared ";
    let mut card = Value::Null;
    for typed in ["incident INC-1", "incident 1", "Incident: #1"] {
        card = chat.answer_to(chat.command("U0ADA", OPS, typed)).await?;
        assert_eq!(card["response_type"], "ephemeral");
        assert!(said(&card).starts_with(named), "{typed} {card}");
        assert_eq!(
            titles(&card),
            [
                "👀 Acknowledge Incident",
                "✅ Resolve Incident",
                "📄 Add Note",
                "🔗 View Incident",
            ]
        );
    }
    let here = chat
        .answer_to(chat.command("U0ADA", WAR_ROOM, "incident"))
        .await?;
    assert!(said(&here).starts_with(named), "{here}");
    let how = "To declare a new incident instead, run `/oneuptime incident` followed by its title.";
    assert!(here["blocks"].to_string().contains(how), "{here}");

    // Its buttons act, as whoever presses them.
    chat.press("U0BOB", OPS, &card, "👀 Acknowledge Incident")
        .await?;
    let acknowledged = w.moved_by(Kind::Incident, incident, State::Acknowledged);
    assert_eq!(acknowledged.await?, [Some(BOB)]);

    // Of a number there is none, a title is made of anything else.
    let none = chat
        .answer_to(chat.command("U0ADA", OPS, "incident 99"))
        .await?;
    assert_eq!(
        said(&none),
        "🔍 There is no incident 99 in this project, or you do not have access to it. To declare a new incident, run `/oneuptime incident` followed by its title."
    );
    let typed = chat.command("U0ADA", OPS, "incident IPv6");
    let form = chat.window_for(typed).await?;
    assert_eq!(form.written_in("incidentTitle")?, "IPv6");
    Ok(())
}

/// `maintenance` opens the form that plans an event. What is wrong with its times is said in it,
/// and nothing is planned; else it closes, and the event is there.
#[tokio::test]
async fn maintenance_is_planned_from_the_form() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    w.maintenance_states().await?;
    let [monitor, offline, label] = w.monitor_status_and_label().await?;
    let typed = chat.command("U0ADA", OPS, "maintenance Database upgrade");
    let form = chat.window_for(typed).await?;
    assert_eq!(
        form.labels(),
        [
            "Event Title",
            "Event Description",
            "Start Date and Time",
            "End Date and Time",
            "Monitors affected",
            "Change Monitor Status to",
            "Labels",
        ]
    );
    assert_eq!(
        form.written_in("scheduledMaintenanceTitle")?,
        "Database upgrade"
    );

    let in_days = |days: i64| (Utc::now() + Duration::days(days)).timestamp();
    let (last_week, next_week) = (in_days(-7), in_days(7));
    let filled_in = |starts_at: Option<i64>, ends_at: i64| {
        let fields = json!({
            "scheduledMaintenanceDescription": "A new version.",
            "startDate": starts_at,
            "endDate": ends_at,
            "scheduledMaintenanceMonitors": ["Checkout API"],
            "monitorStatus": "Offline",
            "labels": ["checkout"],
        });
        form.filled_in("U0ADA", &fields)
    };
    for (starts_at, ends_at, field, wrong) in [
        (None, next_week, "startDate", "Pick a start."),
        (
            Some(last_week),
            next_week,
            "startDate",
            "This is in the past. Pick a start in the future.",
        ),
        (
            Some(next_week),
            next_week,
            "endDate",
            "Pick an end after the start.",
        ),
    ] {
        assert_eq!(
            chat.interacts(&filled_in(starts_at, ends_at)?).await?,
            json!({ "response_action": "errors", "errors": { field: wrong } })
        );
    }
    assert_eq!(w.count("ScheduledMaintenance").await?, 0);

    let sent = filled_in(Some(next_week), next_week + 9_000)?;
    assert_eq!(chat.interacts(&sent).await?, closed());
    let event = w
        .record_called("ScheduledMaintenance", "Database upgrade")
        .await?;
    let (starts_at, ends_at, planned): (DateTime<Utc>, DateTime<Utc>, Value) = sqlx::query_as(
        r#"SELECT "startsAt", "endsAt", jsonb_build_object(
               'description', "description", 'by', "createdByUserId",
               'status', "changeMonitorStatusToId",
               'monitors', (SELECT jsonb_agg("monitorId") FROM "ScheduledMaintenanceMonitor" WHERE "scheduledMaintenanceId" = $1),
               'labels', (SELECT jsonb_agg("labelId") FROM "ScheduledMaintenanceLabel" WHERE "scheduledMaintenanceId" = $1))
           FROM "ScheduledMaintenance" WHERE "_id" = $1"#,
    )
    .bind(event)
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(starts_at.timestamp(), next_week);
    assert_eq!(ends_at.timestamp(), next_week + 9_000);
    assert_eq!(
        planned,
        json!({
            "description": "A new version.",
            "by": ADA,
            "status": offline,
            "monitors": [monitor],
            "labels": [label],
        })
    );
    let created =
        "✅ Maintenance Event #1 created successfully. View maintenance event\n\nStarts: ";
    chat.message(OPS, created).await?;
    // Slack writes the times on the clock of whoever reads them.
    let told = chat.slack.sent("chat.postMessage");
    let told = told.last().ok_or("nothing told")?.to_string();
    for at in [next_week, next_week + 9_000] {
        assert!(told.contains(&format!("<!date^{at}^")), "{told}");
    }
    Ok(())
}

/// What a form offers can be deleted before the form is sent. Whoever sent it is asked to pick
/// again, and reads no id of what is gone (#18692).
#[tokio::test]
async fn a_form_with_a_monitor_that_is_gone_asks_to_pick_again() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    w.maintenance_states().await?;
    let [monitor, ..] = w.monitor_status_and_label().await?;
    let typed = chat.command("U0ADA", OPS, "incident Checkout is down");
    let incident = chat.window_for(typed).await?;
    let typed = chat.command("U0ADA", OPS, "maintenance Database upgrade");
    let event = chat.window_for(typed).await?;
    w.delete_monitor(monitor).await?;

    let next_week = (Utc::now() + Duration::days(7)).timestamp();
    let declared = json!({
        "incidentDescription": "Nobody can pay.",
        "incidentSeverity": "Low",
        "incidentMonitors": ["Checkout API"],
    });
    let planned = json!({
        "scheduledMaintenanceDescription": "A new version.",
        "startDate": next_week,
        "endDate": next_week + 9_000,
        "scheduledMaintenanceMonitors": ["Checkout API"],
    });
    for (form, fields, what) in [
        (incident, declared, "declare the incident"),
        (event, planned, "create the maintenance event"),
    ] {
        let before = chat.slack.sent("chat.postEphemeral").len();
        let sent = form.filled_in("U0ADA", &fields)?;
        assert_eq!(chat.interacts(&sent).await?, closed());
        let told = chat.sent("chat.postEphemeral", before + 1).await?;
        assert_eq!(told[before]["text"], pick_it_again(what));
    }
    assert_eq!(w.count("Incident").await?, 0);
    assert_eq!(w.count("ScheduledMaintenance").await?, 0);
    Ok(())
}

/// `oncall` names who is on call in each schedule, and tells whoever asks that it is them.
#[tokio::test]
async fn who_is_on_call_is_told_in_slack() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let none = chat.answer_to(chat.command("U0ADA", OPS, "oncall")).await?;
    assert_eq!(
        said(&none),
        "👥 No on-call schedules yet. Add one in OneUptime under On-Call → On-Call Schedules."
    );
    w.on_call_now("Nightly", BOB).await?;
    w.schedule("Weekend", &[]).await?;
    let see_all = "\n\nOpen the on-call schedules in OneUptime";
    for (account, typed, name) in [
        ("U0ADA", "on call?", "Bob Kahn"),
        ("U0BOB", "On-Call", "Bob Kahn (you)"),
    ] {
        let told = chat.answer_to(chat.command(account, OPS, typed)).await?;
        assert_eq!(told["response_type"], "ephemeral");
        assert_eq!(
            said(&told),
            format!("👥 On call now\n• Nightly: {name}.\n• Weekend: nobody right now.{see_all}")
        );
    }
    Ok(())
}

/// The commands whose product is switched off on the server say so. The others go on.
#[tokio::test]
async fn a_command_of_a_product_that_is_switched_off_says_so() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::on_a_server_with("incidents", None).await?);
    for (typed, product) in [
        ("oncall", "On-Call"),
        ("page", "On-Call"),
        ("maintenance", "Scheduled Maintenance"),
    ] {
        let told = chat.answer_to(chat.command("U0ADA", OPS, typed)).await?;
        let off = format!("{product} is switched off on this server. A server admin can switch");
        assert!(said(&told).starts_with(&off), "{typed}: {told}");
    }
    let typed = chat.command("U0ADA", OPS, "incident");
    assert_eq!(chat.window_for(typed).await?.title(), "New Incident");
    Ok(())
}

/// Who may do neither in the project is told so, and gets no form.
#[tokio::test]
async fn who_may_not_create_is_told_in_slack() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    w.team("Guests", &[EVE]).await?;
    chat.connect(EVE, "U0EVE").await?;
    w.open(Kind::Incident, Severity::Low, &[]).await?;
    for (typed, refused) in [
        (
            "incident Checkout is down",
            "You do not have permission to declare an incident.",
        ),
        (
            "maintenance Upgrade",
            "You do not have permission to create a maintenance event.",
        ),
        // They learn nothing of an incident they may not read.
        (
            "incident 1",
            "🔍 There is no incident 1 in this project, or you do not have access to it.",
        ),
    ] {
        let told = chat.answer_to(chat.command("U0EVE", OPS, typed)).await?;
        assert!(said(&told).starts_with(refused), "{typed}: {told}");
    }
    assert!(chat.slack.sent("views.open").is_empty());
    Ok(())
}

/// Every shortcut of the app's opens its form, as the command of an older app does.
#[tokio::test]
async fn every_shortcut_of_the_app_opens_its_form() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let manifest: Value = serde_json::from_str(MANIFEST)?;
    let shortcuts = manifest.pointer("/features/shortcuts");
    let shortcuts = shortcuts.and_then(Value::as_array).ok_or("no shortcuts")?;
    let mut opened = Vec::new();
    for picked in shortcuts {
        let pressed = shortcut("U0ADA", &picked["callback_id"]);
        let form = chat.window_for(chat.interacts(&pressed)).await?;
        let name = picked["name"].as_str().unwrap_or_default();
        opened.push((name, form.title().to_string()));

        let command = picked["callback_id"].as_str().unwrap_or_default();
        let typed = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs([
                ("team_id", WORKSPACE),
                ("user_id", "U0ADA"),
                ("channel_id", OPS),
                ("command", command),
                ("text", "Checkout is down"),
                ("trigger_id", "the-trigger"),
                ("response_url", &chat.answers),
            ])
            .finish();
        let kind = "application/x-www-form-urlencoded";
        let typed = chat.sends("/api/slack/interactive", kind, typed);
        let older = chat.window_for(typed).await?;
        assert_eq!(older.title(), form.title());
        let mut fields = older.fields();
        let title = fields.next().ok_or("an empty form")?;
        assert_eq!(title["element"]["initial_value"], "Checkout is down");
    }
    assert_eq!(
        opened,
        [
            (
                "Create Scheduled Event",
                "New Maintenance Event".to_string()
            ),
            ("Create New Incident", "New Incident".to_string()),
        ]
    );
    Ok(())
}

/// The Home tab shows what concerns whoever opens it, and every button on it does what it says.
#[tokio::test]
async fn every_button_of_the_home_tab_acts() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let home = chat.home_of("U0ADA").await?;
    let shows = said(&home);
    let shows: Vec<&str> = shows.split("\n\n").collect();
    assert_eq!(
        shows,
        [
            "👋 Hi Ada",
            "Here's what is happening in Acme.",
            "📟 Your on-call",
            "⚪ You're not on call right now, and no shift of yours is coming up.",
            "✅ No open incidents.",
            "✅ No open alerts.",
        ]
    );

    let incident = w.open(Kind::Incident, Severity::Low, &[]).await?;
    w.open_called(Kind::Alert, "Disk is full").await?;
    w.on_call_now("Nightly", ADA).await?;
    let home = chat.home_of("U0ADA").await?;
    let shows = said(&home);
    for part in [
        "🟢 You're on call in Nightly.",
        "🚨 Open incidents\n\n• #1 Checkout down · Low · Created · since ",
        "⚠️ Open alerts\n\n• #1 Disk is full · Critical · Created · since ",
    ] {
        assert!(shows.contains(part), "{part}\n{shows}");
    }
    let link = format!("{SERVER}/dashboard/{PROJECT}/incidents/{incident}");
    assert!(home.to_string().contains(&link), "{home}");

    assert_eq!(
        titles(&home),
        [
            "🚨 Declare incident",
            "📟 Page someone",
            "🛠️ Schedule maintenance",
            "👥 Who's on call",
        ]
    );
    let mut opened = Vec::new();
    for button in buttons(&home) {
        let pressed = press_on(&home, "U0ADA", button);
        let window = chat.window_for(chat.interacts(&pressed)).await?;
        opened.push((window.title().to_string(), said(&window.0)));
    }
    let window = |title: &str, says: &str| (title.to_string(), says.to_string());
    let on_call =
        "👥 On call now\n• Nightly: Ada Lovelace (you).\n\nOpen the on-call schedules in OneUptime";
    assert_eq!(
        opened,
        [
            window("New Incident", ""),
            window("Page someone", ""),
            window("New Maintenance Event", ""),
            window("OneUptime", on_call),
        ]
    );
    Ok(())
}

/// The app says hello in a channel somebody adds it to, and welcomes whoever opens its Messages
/// tab: once each, however often Slack tells of it.
#[tokio::test]
async fn the_app_says_hello_once() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let joined = |who: &str| {
        json!({
            "type": "member_joined_channel", "user": who, "channel": OPS, "inviter": "U0ADA",
        })
    };
    let opened = |who: &str| json!({ "type": "app_home_opened", "user": who, "channel": "D0", "tab": "messages" });
    for event in [
        // Bob joined it too.
        joined("U0BOB"),
        joined("U0BOT"),
        joined("U0BOT"),
        opened("U0ADA"),
        opened("U0ADA"),
        opened("U0FAY"),
    ] {
        chat.event(&event).await?;
    }
    let hello = chat
        .message(OPS, "👋 Hi, I'm OneUptime. @mention me with a question")
        .await?;
    assert!(hello.contains("`/oneuptime help`"), "{hello}");
    let welcome = "👋 Hi, I'm OneUptime. I post your incidents";
    let welcomed = chat.message("U0ADA", welcome).await?;
    assert!(!welcomed.contains("Connect"), "{welcomed}");
    // Fay's account is not connected.
    let welcomed = chat.message("U0FAY", welcome).await?;
    assert!(
        welcomed.contains("🔗 Connect your Slack account first, so OneUptime can act as you"),
        "{welcomed}"
    );
    let posted = chat.slack.sent("chat.postMessage");
    let mut offered: Vec<(&str, &str)> = posted
        .iter()
        .flat_map(|message| {
            let place = message["channel"].as_str().unwrap_or_default();
            titles(message).into_iter().map(move |title| (place, title))
        })
        .collect();
    offered.sort_unstable();
    assert_eq!(
        offered,
        [
            (OPS, "Set up notifications"),
            ("U0FAY", "Connect Slack account"),
        ]
    );
    assert_eq!(posted.len(), 3, "{posted:?}");
    Ok(())
}

/// Somebody whose account is not connected is asked to connect it by everything they ask for,
/// alone, with what they can do again afterwards.
#[tokio::test]
async fn who_is_not_connected_is_asked_to_connect_in_slack() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let prompt = |purpose: &str, again: &str| {
        format!(
            "🔗 Connect your Slack account to {purpose}. It takes one click. Then {again} again."
        )
    };
    for (typed, purpose, again) in [
        (
            "incident Checkout is down",
            "declare an incident",
            "incident",
        ),
        ("incident #1", "see this incident", "incident #1"),
        ("maintenance", "create a maintenance event", "maintenance"),
        ("oncall", "see who is on call", "oncall"),
        ("page <@U0BOB> Checkout is down", "page someone", "page"),
    ] {
        let asked = chat.answer_to(chat.command("U0FAY", OPS, typed)).await?;
        assert_eq!(asked["response_type"], "ephemeral");
        let again = format!("run /oneuptime {again}");
        assert_eq!(said(&asked), prompt(purpose, &again), "{typed}");
        assert_eq!(titles(&asked), ["Connect Slack account"]);
        let link = buttons(&asked)[0]["url"].as_str().unwrap_or_default();
        let settings = format!("{SERVER}/dashboard/{PROJECT}/user-settings/slack-integration");
        assert!(link.starts_with(&settings), "{link}");
    }

    // There is no message to answer beside, so that a window says it.
    let pressed = shortcut("U0FAY", &json!("/incident"));
    let window = chat.window_for(chat.interacts(&pressed)).await?;
    let again = "press Create New Incident";
    assert_eq!(said(&window.0), prompt("declare an incident", again));
    let home = chat.home_of("U0FAY").await?;
    assert!(said(&home).contains("Connect your Slack account"), "{home}");
    assert_eq!(titles(&home), ["Connect Slack account"]);
    Ok(())
}
