//! What the card of an incident, an alert, an episode or a maintenance event asks for in Slack
//! (#16990), from the press to what is written: a note, another state, on-call policies, and for
//! an incident its severity, who has which role, its custom fields and a page about it. What
//! people type as a command has tests of its own (`slack_commands_pg`).

use chrono::{Duration, Utc};
use ou_domain_incidents::public_note_approvals::PublicNoteAsks;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::chat_pages_pg::{said, until, Chat, Form, OPS, SERVER};
use crate::on_call_world::{
    run_sql, signed_in, Kind, OnCallWorld, Severity, State, TestResult, ADA, BOB, CAT, PROJECT,
};
use crate::roles_of_paged_people_pg::role;
use crate::slack_commands_pg::{buttons, closed, titles};

/// An open record that has a card.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Record {
    /// How the card's buttons are called: `ViewAdd{name}Note` asks for a note on it.
    pub(crate) name: &'static str,
    /// What its notes and its timeline name it by.
    pub(crate) column: &'static str,
    /// Its states: their table, and the column of its timeline that names one.
    pub(crate) states: (&'static str, &'static str),
    pub(crate) id: Uuid,
}

impl OnCallWorld {
    /// What asks people to approve public notes, for the forms and the buttons of a chat.
    pub(crate) fn public_note_asks(&self) -> PublicNoteAsks {
        PublicNoteAsks::from_executor_deps(&self.workers())
    }

    /// An open record of each kind that has a card.
    pub(crate) async fn one_of_each(&self) -> TestResult<[Record; 5]> {
        const OF_INCIDENTS: (&str, &str) = ("IncidentState", "incidentStateId");
        const OF_ALERTS: (&str, &str) = ("AlertState", "alertStateId");
        self.maintenance_states().await?;
        let in_days = |days: i64| (Utc::now() + Duration::days(days)).to_rfc3339();
        let event = json!({
            "projectId": PROJECT, "title": "Upgrade", "startsAt": in_days(1), "endsAt": in_days(2),
        });
        Ok([
            Record {
                name: "Incident",
                column: "incidentId",
                states: OF_INCIDENTS,
                id: self.open(Kind::Incident, Severity::Low, &[]).await?,
            },
            Record {
                name: "Alert",
                column: "alertId",
                states: OF_ALERTS,
                id: self.open(Kind::Alert, Severity::Low, &[]).await?,
            },
            Record {
                name: "IncidentEpisode",
                column: "incidentEpisodeId",
                states: OF_INCIDENTS,
                id: self.open(Kind::IncidentEpisode, Severity::Low, &[]).await?,
            },
            Record {
                name: "AlertEpisode",
                column: "alertEpisodeId",
                states: OF_ALERTS,
                id: self.open(Kind::AlertEpisode, Severity::Low, &[]).await?,
            },
            Record {
                name: "ScheduledMaintenance",
                column: "scheduledMaintenanceId",
                states: ("ScheduledMaintenanceState", "scheduledMaintenanceStateId"),
                id: self.create_row("ScheduledMaintenance", event).await?,
            },
        ])
    }

    /// The notes of a kind on a record, once there are as many: what each says, and whose it is.
    pub(crate) async fn notes(
        &self,
        record: Record,
        kind: &str,
        count: usize,
    ) -> TestResult<Vec<(String, Option<Uuid>)>> {
        let (name, column) = (record.name, record.column);
        until(&format!("{count} notes in {name}{kind}Note"), || async {
            let notes = format!(
                r#"SELECT "note", "createdByUserId" FROM "{name}{kind}Note"
                   WHERE "{column}" = $1 ORDER BY "createdAt""#
            );
            let notes = sqlx::query_as(sqlx::AssertSqlSafe(notes)).bind(record.id);
            let notes: Vec<(String, Option<Uuid>)> = notes.fetch_all(&self.pool).await?;
            Ok((notes.len() >= count).then_some(notes))
        })
        .await
    }

    /// Who moved a record to the state called `state`, once somebody did.
    pub(crate) async fn who_moved(&self, record: Record, state: &str) -> TestResult<Option<Uuid>> {
        let (name, column, (states, state_column)) = (record.name, record.column, record.states);
        until(&format!("{name} in {state}"), || async {
            let moved = format!(
                r#"SELECT change."createdByUserId" FROM "{name}StateTimeline" change
                   JOIN "{states}" state ON state."_id" = change."{state_column}"
                   WHERE change."{column}" = $1 AND state."name" = $2"#
            );
            let moved = sqlx::query_scalar(sqlx::AssertSqlSafe(moved));
            let moved = moved.bind(record.id).bind(state);
            Ok(moved.fetch_optional(&self.pool).await?)
        })
        .await
    }

    /// Who has a role on an incident, once `looked_for` do: the role, the person's first name and
    /// whoever gave it to them.
    pub(crate) async fn holders(
        &self,
        incident: Uuid,
        looked_for: &[(&str, &str)],
    ) -> TestResult<Vec<(String, String, Option<Uuid>)>> {
        until(&format!("{looked_for:?} on the incident"), || async {
            let holders: Vec<(String, String, Option<Uuid>)> = sqlx::query_as(
                r#"SELECT role."name", split_part(person."name", ' ', 1), held."createdByUserId"
                   FROM "IncidentMember" held
                   JOIN "IncidentRole" role ON role."_id" = held."incidentRoleId"
                   JOIN "User" person ON person."_id" = held."userId"
                   WHERE held."incidentId" = $1 AND held."deletedAt" IS NULL
                   ORDER BY role."name", person."name""#,
            )
            .bind(incident)
            .fetch_all(&self.pool)
            .await?;
            let held = holders.iter();
            let held = held.map(|(role, person, _)| (role.as_str(), person.as_str()));
            let is_so = held.eq(looked_for.iter().copied());
            Ok(is_so.then_some(holders))
        })
        .await
    }

    /// A column of an incident as JSON, once it is `expected`.
    pub(crate) async fn incident_has(
        &self,
        incident: Uuid,
        column: &str,
        expected: &Value,
    ) -> TestResult {
        until(&format!("{column} {expected}"), || async {
            let value = format!(r#"SELECT to_jsonb("{column}") FROM "Incident" WHERE "_id" = $1"#);
            let value = sqlx::query_scalar(sqlx::AssertSqlSafe(value)).bind(incident);
            let value: Option<Value> = value.fetch_one(&self.pool).await?;
            Ok((value.as_ref() == Some(expected)).then_some(()))
        })
        .await
    }

    /// A custom field of the project's incidents.
    pub(crate) async fn custom_field(&self, name: &str, kind: &str, options: &str) -> TestResult {
        let field = json!({
            "projectId": PROJECT, "name": name, "customFieldType": kind,
            "dropdownOptions": options,
        });
        self.create_row("IncidentCustomField", field).await?;
        Ok(())
    }
}

impl Form {
    /// What the field that says `label` is sent under.
    fn named(&self, label: &str) -> TestResult<&str> {
        let mut fields = self.fields();
        let field = fields.find(|field| field["label"]["text"] == label);
        let name = field.and_then(|field| field["block_id"].as_str());
        Ok(name.ok_or_else(|| format!("no {label} in {}", self.0))?)
    }

    /// What the field that says `label` offers.
    fn offered(&self, label: &str) -> TestResult<Vec<&str>> {
        self.choices(self.named(label)?)
    }

    /// The title of what is picked in the field that says `label` as the form opens.
    fn picked(&self, label: &str) -> TestResult<&Value> {
        let element = &self.field(self.named(label)?)?["element"];
        Ok(&element["initial_option"]["text"]["text"])
    }

    /// The form as Slack sends it once `account` filled in these fields, each by what it is
    /// called. The rest is left as it was.
    fn answered(&self, account: &str, answers: &Value) -> TestResult<Value> {
        let mut fields = Map::new();
        for (label, answer) in answers.as_object().into_iter().flatten() {
            fields.insert(self.named(label)?.to_string(), answer.clone());
        }
        self.filled_in(account, &Value::Object(fields))
    }
}

/// What a button asks for, or an entry of a menu.
fn button(action_id: &str, value: &str) -> Value {
    json!({ "type": "button", "action_id": action_id, "value": value })
}

/// The entries of the menu of a message: what each says, and what Slack sends of one picked.
fn menu(shown: &Value) -> Vec<(String, Value)> {
    let elements = buttons(shown).into_iter();
    elements
        .filter(|element| element["type"] == "overflow")
        .flat_map(|menu| {
            let options = menu["options"].as_array().into_iter().flatten();
            options.map(|option| {
                let title = option["text"]["text"].as_str().unwrap_or_default();
                let picked = json!({
                    "type": "overflow",
                    "action_id": menu["action_id"],
                    "selected_option": option,
                });
                (title.to_string(), picked)
            })
        })
        .collect()
}

impl Chat {
    /// The form that opens for `account` once they press `action_id` on a record's card in a
    /// channel.
    async fn opens(&self, account: &str, action_id: &str, record: Uuid) -> TestResult<Form> {
        let button = button(action_id, &record.to_string());
        let pressed = self.presses(account, OPS, &button, false);
        self.window_for(pressed).await
    }

    /// Sends a form as `account` answered it, which closes it.
    async fn answers(&self, account: &str, form: &Form, answers: &Value) -> TestResult {
        let sent = form.answered(account, answers)?;
        assert_eq!(self.interacts(&sent).await?, closed(), "{answers}");
        Ok(())
    }

    /// What one person alone was told in a channel, the first first, once there are as many.
    pub(crate) async fn whispered(&self, count: usize) -> TestResult<Vec<String>> {
        let told = self.sent("chat.postEphemeral", count).await?;
        self.on_call.settle().await;
        assert_eq!(self.slack.sent("chat.postEphemeral").len(), count);
        Ok(told.iter().map(said).collect())
    }

    /// Nobody was told anything alone, once everything behind the requests is done.
    pub(crate) async fn is_quiet(&self) {
        self.on_call.settle().await;
        for method in ["chat.postEphemeral", "/answers"] {
            assert_eq!(self.slack.sent(method), Vec::<Value>::new(), "{method}");
        }
    }
}

/// Every entry of the menu under an incident opens its form, about that incident.
#[tokio::test]
async fn every_entry_of_an_incidents_menu_opens_its_form() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    role(w, "Incident Commander", true, false).await?;
    w.custom_field("Customer", "Text", "").await?;
    w.open(Kind::Incident, Severity::Critical, &[]).await?;
    let typed = chat.command("U0ADA", OPS, "incident 1");
    let card = chat.answer_to(typed).await?;
    let mut opened = Vec::new();
    for (title, entry) in menu(&card) {
        let pressed = chat.presses("U0ADA", OPS, &entry, true);
        let form = chat.window_for(pressed).await?;
        assert!(
            title == "➡️ Change Incident State" || said(&form.0).contains("#1 Checkout down"),
            "{title}: {}",
            form.0
        );
        let asks = form.labels().join(", ");
        opened.push([title, form.title().to_string(), asks]);
    }
    assert_eq!(
        opened,
        [
            ["⚠️ Change Severity", "Change Severity", "Incident Severity"],
            [
                "➡️ Change Incident State",
                "Change Incident State",
                "Incident State"
            ],
            ["👤 Assign Role", "Assign Role", "Role, Person"],
            [
                "📟 Page Someone",
                "Page someone",
                "Who to page, Page them as, Message"
            ],
            ["📝 Edit Custom Fields", "Edit Custom Fields", "Customer"],
        ]
    );
    Ok(())
}

/// Add Note asks which kind of note it is where a record can be on a status page, and adds the
/// one picked for whoever sent the form. The channel shows it: nobody is told it a second time.
#[tokio::test]
async fn a_note_is_added_to_every_kind_of_record() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let whose = [("Rolled **back**".to_string(), Some(ADA))];
    for (record, noun) in w.one_of_each().await?.into_iter().zip([
        "incident",
        "alert",
        "incident episode",
        "alert episode",
        "maintenance event",
    ]) {
        let opens = format!("ViewAdd{}Note", record.name);
        let form = chat.opens("U0ADA", &opens, record.id).await?;
        let nothing = form.answered("U0ADA", &json!({}))?;
        if record.states.0 == "AlertState" {
            assert_eq!(form.title(), "Add Private Note", "{record:?}");
            assert_eq!(form.labels(), ["Note"]);
            assert_eq!(
                chat.interacts(&nothing).await?,
                json!({ "response_action": "errors", "errors": { "note": "Type a note." } })
            );
            let note = json!({ "Note": "Rolled **back**" });
            chat.answers("U0ADA", &form, &note).await?;
            assert_eq!(w.notes(record, "Internal", 1).await?, whose, "{record:?}");
            continue;
        }
        assert_eq!(form.title(), "Add Note", "{record:?}");
        assert_eq!(form.labels(), ["Note Type", "Note"]);
        let public = "Public Note (Will be posted on Status Page)";
        let private = format!("Private Note (Only people who can see the {noun} can read it)");
        assert_eq!(form.offered("Note Type")?, [public, private.as_str()]);
        assert_eq!(
            chat.interacts(&nothing).await?,
            json!({ "response_action": "errors", "errors": {
                "note": "Type a note.", "noteType": "Pick a note type.",
            } })
        );
        for (kind, title) in [("Public", public), ("Internal", &private)] {
            let note = json!({ "Note Type": title, "Note": "Rolled **back**" });
            chat.answers("U0ADA", &form, &note).await?;
            assert_eq!(w.notes(record, kind, 1).await?, whose, "{record:?}");
        }
        for kind in ["Public", "Internal"] {
            assert_eq!(w.notes(record, kind, 1).await?.len(), 1, "{record:?}");
        }
    }
    chat.is_quiet().await;
    Ok(())
}

/// A private incident takes private notes only, and says so.
#[tokio::test]
async fn a_private_incident_takes_private_notes_only() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let [incident, ..] = w.one_of_each().await?;
    let opened_before = chat.opens("U0ADA", "ViewAddIncidentNote", incident.id);
    let opened_before = opened_before.await?;
    let owns = json!({ "projectId": PROJECT, "incidentId": incident.id, "userId": ADA });
    w.create_row("IncidentOwnerUser", owns).await?;
    w.change("Incident", incident.id, json!({ "isPrivate": true }))
        .await?;

    let form = chat
        .opens("U0ADA", "ViewAddIncidentNote", incident.id)
        .await?;
    assert_eq!(form.title(), "Add Private Note");
    assert_eq!(form.labels(), ["Note"]);
    assert_eq!(
        said(&form.0),
        "🔒 This incident is private, so this note is private too: only the people who can see the incident can read it."
    );
    // A form from before asks for a public note, which becomes a private one.
    let public = "Public Note (Will be posted on Status Page)";
    let note = json!({ "Note Type": public, "Note": "It was us." });
    chat.answers("U0ADA", &opened_before, &note).await?;
    assert_eq!(
        w.notes(incident, "Internal", 1).await?,
        [("It was us.".to_string(), Some(ADA))]
    );
    assert_eq!(
        chat.whispered(1).await?,
        ["📄 You added a private note to Incident #1. The incident is private, so public notes cannot be added to it."]
    );
    assert_eq!(w.count("IncidentPublicNote").await?, 0);
    Ok(())
}

/// A public note that somebody has to approve first is held back, and whoever wrote it is told
/// whom it waits for.
#[tokio::test]
async fn a_public_note_that_waits_for_approval_says_for_whom() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let [incident, ..] = w.one_of_each().await?;
    let step = json!({
        "projectId": PROJECT, "eventType": "Incident", "name": "Legal",
        "approverUsers": [{ "_id": BOB }], "approverTeams": [],
    });
    w.create_row("PublicNoteApprovalStep", step).await?;
    let is_asked = r#"UPDATE "Project" SET "requireApprovalForIncidentPublicNotes" = TRUE"#;
    run_sql(&w.pool, is_asked.to_string()).await?;

    let form = chat.opens("U0ADA", "ViewAddIncidentNote", incident.id);
    let form = form.await?;
    let public = "Public Note (Posted on Status Page once approved)";
    assert_eq!(form.offered("Note Type")?[0], public);
    let note = json!({ "Note Type": public, "Note": "We are on it." });
    chat.answers("U0ADA", &form, &note).await?;
    w.notes(incident, "Public", 1).await?;
    assert_eq!(
        chat.whispered(1).await?,
        ["⏳ Sent for approval: your public note on Incident #1 is published on status pages once it is approved. It waits for Legal: Bob Kahn."]
    );
    let is_published: bool =
        sqlx::query_scalar(r#"SELECT "isPublished" FROM "IncidentPublicNote""#)
            .fetch_one(&w.pool)
            .await?;
    assert!(!is_published);
    Ok(())
}

/// Change State offers every state after the one a record is in, also those the project added,
/// and moves the record there for whoever sent the form.
#[tokio::test]
async fn a_record_is_moved_to_any_later_state() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    for (record, title, label) in w
        .one_of_each()
        .await?
        .into_iter()
        .zip([
            ("Change Incident State", "Incident State"),
            ("Change Alert State", "Alert State"),
            ("Change Episode State", "Episode State"),
            ("Change Episode State", "Episode State"),
            ("Change Maintenance State", "Scheduled Maintenance State"),
        ])
        .map(|(record, (title, label))| (record, title, label))
    {
        let later = match record.name {
            "ScheduledMaintenance" => ["Ongoing", "Ended", "Completed"],
            _ => ["Acknowledged", "Investigating", "Resolved"],
        };
        let opens = format!("ViewChange{}State", record.name);
        let form = chat.opens("U0BOB", &opens, record.id).await?;
        assert_eq!(form.title(), title);
        assert_eq!(form.labels(), [label]);
        assert_eq!(form.offered(label)?, later);
        let nothing = form.answered("U0BOB", &json!({}))?;
        let missing = json!({ form.named(label)?: "Pick a state." });
        assert_eq!(
            chat.interacts(&nothing).await?,
            json!({ "response_action": "errors", "errors": missing })
        );
        chat.answers("U0BOB", &form, &json!({ label: later[1] }))
            .await?;
        let moved = w.who_moved(record, later[1]).await?;
        assert_eq!(moved, Some(BOB), "{record:?}");
        // The next form starts from there.
        let form = chat.opens("U0ADA", &opens, record.id).await?;
        assert_eq!(form.offered(label)?, later[2..]);
    }
    chat.is_quiet().await;
    Ok(())
}

/// A state that is only for some labels is a choice for a record that carries one of them, and for
/// no other: here the project's own Investigating, a step of a certificate's renewal. A record that
/// is in it goes on from there whatever its labels are.
#[tokio::test]
async fn a_state_for_some_labels_is_offered_where_they_are() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let label = |name: &str| json!({ "projectId": PROJECT, "name": name, "color": "#0000ff" });
    let certificates = w.create_row("Label", label("Certificates")).await?;
    let databases = w.create_row("Label", label("Databases")).await?;
    let records = w.one_of_each().await?;
    for (states, column) in [
        ("IncidentState", "incidentStateId"),
        ("AlertState", "alertStateId"),
    ] {
        // Whoever marks a built-in state so past the server's rules changes nothing.
        let kept = format!(
            r#"INSERT INTO "{states}OnlyForLabel" ("{column}", "labelId")
               SELECT "_id", '{certificates}' FROM "{states}"
               WHERE "name" IN ('Investigating', 'Resolved')"#
        );
        run_sql(&w.pool, kept).await?;
    }
    for record in records {
        let opens = format!("ViewChange{}State", record.name);
        let field = match record.name {
            "Incident" => "Incident State",
            "Alert" => "Alert State",
            "ScheduledMaintenance" => "Scheduled Maintenance State",
            _ => "Episode State",
        };
        if record.name == "ScheduledMaintenance" {
            let form = chat.opens("U0BOB", &opens, record.id).await?;
            assert_eq!(form.offered(field)?, ["Ongoing", "Ended", "Completed"]);
            continue;
        }
        let put = |label: Uuid| {
            format!(
                r#"INSERT INTO "{}Label" ("{}", "labelId") VALUES ('{}', '{label}')"#,
                record.name, record.column, record.id
            )
        };
        for (label, offered) in [
            (None, ["Acknowledged", "Resolved"].as_slice()),
            (Some(databases), &["Acknowledged", "Resolved"]),
            (
                Some(certificates),
                &["Acknowledged", "Investigating", "Resolved"],
            ),
        ] {
            if let Some(label) = label {
                run_sql(&w.pool, put(label)).await?;
            }
            let form = chat.opens("U0BOB", &opens, record.id).await?;
            assert_eq!(form.offered(field)?, offered, "{record:?} {label:?}");
        }
        let form = chat.opens("U0BOB", &opens, record.id).await?;
        chat.answers("U0BOB", &form, &json!({ field: "Investigating" }))
            .await?;
        w.who_moved(record, "Investigating").await?;
        let off = format!(
            r#"DELETE FROM "{}Label" WHERE "{}" = '{}'"#,
            record.name, record.column, record.id
        );
        run_sql(&w.pool, off).await?;
        let form = chat.opens("U0BOB", &opens, record.id).await?;
        assert_eq!(form.offered(field)?, ["Resolved"], "{record:?}");
    }
    chat.is_quiet().await;
    Ok(())
}

/// Execute On-Call Policy starts each policy that was picked for whoever sent the form, and pages
/// its people. Once the record is resolved, it says so and pages nobody.
#[tokio::test]
async fn the_policies_picked_page_their_people() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    w.policy("Primary", &[(&[BOB], 5)]).await?;
    w.policy("Database", &[(&[CAT], 5)]).await?;
    let label = "On-Call Policies";
    let mut told = 0;
    for kind in Kind::ALL {
        let record = w.open(kind, Severity::Low, &[]).await?;
        let opens = format!("ViewExecute{}OnCallPolicy", kind.table());
        let form = chat.opens("U0ADA", &opens, record).await?;
        assert_eq!(form.title(), "Execute On-Call Policy");
        assert_eq!(form.labels(), [label]);
        assert_eq!(form.offered(label)?, ["Database", "Primary"]);
        let nothing = form.answered("U0ADA", &json!({}))?;
        assert_eq!(
            chat.interacts(&nothing).await?,
            json!({ "response_action": "errors", "errors": {
                "onCallPolicy": "Pick at least one on-call policy.",
            } })
        );
        let both = json!({ label: ["Primary", "Database"] });
        chat.answers("U0ADA", &form, &both).await?;
        assert_eq!(w.paged(kind, record, 2).await?, ["Bob", "Cat"], "{kind:?}");
        let runs = w.runs(kind, record).await?;
        let policies: Vec<&str> = runs.iter().map(|run| run.policy.as_str()).collect();
        assert_eq!(policies, ["Primary", "Database"]);
        let by: Vec<Option<Uuid>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT DISTINCT "triggeredByUserId" FROM "OnCallDutyPolicyExecutionLog"
               WHERE "{}" = $1"#,
            kind.triggered_by()
        )))
        .bind(record)
        .fetch_all(&w.pool)
        .await?;
        assert_eq!(by, [Some(ADA)]);
        assert_eq!(chat.slack.sent("chat.postEphemeral").len(), told);

        // The form that is still open somewhere, and the button.
        let bob = signed_in(BOB);
        w.move_to(kind, record, State::Resolved, &bob).await?;
        chat.answers("U0ADA", &form, &json!({ label: ["Primary"] }))
            .await?;
        told += 1;
        let late = chat.whispered(told).await?;
        let late = late.last().ok_or("nothing told")?;
        assert!(
            late.contains(" was already resolved by Bob Kahn at ")
                && late.ends_with(", so no on-call policy was started."),
            "{late}"
        );
        let button = button(&opens, &record.to_string());
        let pressed = chat.presses("U0ADA", OPS, &button, false);
        let answer = said(&chat.answer_to(pressed).await?);
        assert_eq!(&answer, late);
        assert_eq!(w.runs(kind, record).await?.len(), 2);
    }
    Ok(())
}

/// Change Severity opens with the severity the incident has, and gives it the one picked.
#[tokio::test]
async fn the_severity_of_an_incident_is_changed() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let incident = w.open(Kind::Incident, Severity::Critical, &[]).await?;
    let label = "Incident Severity";
    let form = chat.opens("U0ADA", "ViewChangeIncidentSeverity", incident);
    let form = form.await?;
    assert_eq!(said(&form.0), "🚨 #1 Checkout down");
    assert_eq!(form.offered(label)?, ["Critical", "Low"]);
    assert_eq!(form.picked(label)?, "Critical");
    // Left as it is, nothing is written.
    chat.answers("U0ADA", &form, &json!({})).await?;
    assert_eq!(
        chat.whispered(1).await?,
        ["Incident #1 is already Critical. Nothing changed."]
    );
    chat.answers("U0ADA", &form, &json!({ label: "Low" }))
        .await?;
    let low = json!(Kind::Incident.severity(Severity::Low));
    w.incident_has(incident, "incidentSeverityId", &low).await?;
    assert_eq!(chat.whispered(1).await?.len(), 1);
    Ok(())
}

/// Assign Role gives somebody a role on the incident. One that takes one person moves to them.
#[tokio::test]
async fn a_role_is_given_and_handed_on() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let responder = role(w, "Responder", false, true).await?;
    role(w, "Commander", true, false).await?;
    let incident = w.open(Kind::Incident, Severity::Low, &[]).await?;
    let form = chat.opens("U0ADA", "ViewAssignIncidentRole", incident);
    let form = form.await?;
    // The primary role first, and whoever asks.
    assert_eq!(form.offered("Role")?, ["Commander", "Responder"]);
    let people = form.offered("Person")?;
    assert_eq!(people[..2], ["Ada Lovelace (you)", "Bob Kahn"]);
    assert_eq!(form.picked("Role")?, "Commander");
    assert_eq!(form.picked("Person")?, "Ada Lovelace (you)");

    let is_held_by = |role: &str, person: &str| (role.to_string(), person.to_string(), Some(ADA));
    chat.answers("U0ADA", &form, &json!({ "Person": "Bob Kahn" }))
        .await?;
    let held = w.holders(incident, &[("Commander", "Bob")]).await?;
    assert_eq!(held, [is_held_by("Commander", "Bob")]);
    let all = [
        ("Commander", "Bob"),
        ("Responder", "Bob"),
        ("Responder", "Cat"),
    ];
    for (person, held) in [("Bob Kahn", &all[..2]), ("Cat Stevens", &all[..])] {
        let responder = json!({ "Role": "Responder", "Person": person });
        chat.answers("U0ADA", &form, &responder).await?;
        w.holders(incident, held).await?;
    }

    let form = chat.opens("U0BOB", "ViewAssignIncidentRole", incident);
    let form = form.await?;
    let who = said(&form.0);
    assert!(
        who.starts_with("🚨 #1 Checkout down\n👤 Commander: Bob Kahn · Responder: Bob Kahn and "),
        "{who}"
    );
    chat.answers("U0BOB", &form, &json!({ "Person": "Cat Stevens" }))
        .await?;
    let handed_on = [("Commander", "Cat"), all[1], all[2]];
    w.holders(incident, &handed_on).await?;
    chat.is_quiet().await;

    // It is hers already.
    chat.answers("U0BOB", &form, &json!({ "Person": "Cat Stevens" }))
        .await?;
    assert_eq!(
        chat.whispered(1).await?,
        ["Cat Stevens is already Commander on Incident #1. Nothing changed."]
    );

    // Bob and Cat have shared Responder since before it took one person. Now it is Ada's alone.
    run_sql(
        &w.pool,
        format!(
            r#"UPDATE "IncidentRole" SET "canAssignMultipleUsers" = FALSE WHERE "_id" = '{responder}'"#
        ),
    )
    .await?;
    let form = chat.opens("U0ADA", "ViewAssignIncidentRole", incident);
    let form = form.await?;
    let to_ada = json!({ "Role": "Responder", "Person": "Ada Lovelace (you)" });
    chat.answers("U0ADA", &form, &to_ada).await?;
    let alone = [("Commander", "Cat"), ("Responder", "Ada")];
    w.holders(incident, &alone).await?;
    Ok(())
}

/// Edit Custom Fields asks for every field of the project's, filled in with what the incident
/// holds. What a field does not take is said under it; what was changed is written.
#[tokio::test]
async fn custom_fields_are_filled_in() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let incident = w.open(Kind::Incident, Severity::Low, &[]).await?;
    let edit = button("ViewEditIncidentCustomFields", &incident.to_string());
    let pressed = chat.presses("U0ADA", OPS, &edit, false);
    assert_eq!(
        said(&chat.answer_to(pressed).await?),
        "This project has no incident custom fields yet. Add them in OneUptime under Incidents → Settings → Fields &amp; Workflow → Custom Fields."
    );
    for (name, kind) in [
        ("Customer", "Text"),
        ("Users", "Number"),
        ("Region", "Dropdown"),
        ("Due", "Date"),
        ("Called at", "DateTime"),
    ] {
        w.custom_field(name, kind, "EU\nUS").await?;
    }
    let held = json!({ "Customer": "Initech", "Region": "EU", "Users": 12 });
    w.change("Incident", incident, json!({ "customFields": held }))
        .await?;

    let opened = chat.opens("U0ADA", "ViewEditIncidentCustomFields", incident);
    let form = opened.await?;
    assert_eq!(
        form.labels(),
        ["Customer", "Users", "Region", "Due", "Called at"]
    );
    assert_eq!(form.written_in(form.named("Customer")?)?, "Initech");
    assert_eq!(form.written_in(form.named("Users")?)?, "12");
    assert_eq!(form.picked("Region")?, "EU");
    let users = form.named("Users")?;
    let typed = form.answered("U0ADA", &json!({ "Users": "many" }))?;
    assert_eq!(
        chat.interacts(&typed).await?,
        json!({ "response_action": "errors", "errors": { users: "Enter a number." } })
    );
    // Bob changed another field while the form was open.
    let meanwhile = json!({ "Customer": "Hooli", "Region": "EU", "Users": 12 });
    w.change("Incident", incident, json!({ "customFields": meanwhile }))
        .await?;
    let answers = json!({
        "Users": "1200", "Region": "US", "Due": "2026-10-15", "Called at": 1_792_051_200,
    });
    chat.answers("U0ADA", &form, &answers).await?;
    let now = json!({
        "Customer": "Hooli", "Users": 1200, "Region": "US", "Due": "2026-10-15",
        "Called at": "2026-10-15T08:00:00.000Z",
    });
    w.incident_has(incident, "customFields", &now).await?;
    // Nothing was said but that there were no fields yet.
    w.settle().await;
    assert_eq!(chat.slack.sent("/answers").len(), 1);
    assert!(chat.slack.sent("chat.postEphemeral").is_empty());
    Ok(())
}

/// Page Someone on an incident's card pages about that incident.
#[tokio::test]
async fn somebody_is_paged_about_the_incident_of_a_card() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let incident = w.open(Kind::Incident, Severity::Low, &[]).await?;
    let form = chat.opens("U0ADA", "ViewPageAboutIncident", incident);
    let form = form.await?;
    let sent = chat.submit(&form, &["Bob Kahn"], "Please look at this.");
    assert_eq!(sent.await?, closed());
    assert_eq!(w.paged(Kind::Incident, incident, 1).await?, ["Bob"]);
    assert_eq!(w.count("Alert").await?, 0);
    // The channel shows the page, so Ada is told nothing more.
    let shown = chat.slack.shown_in(OPS);
    let shows_bob = shown.last().is_some_and(|shown| shown.contains("Bob Kahn"));
    assert!(shows_bob, "{shown:?}");
    assert!(chat.slack.sent("chat.postEphemeral").is_empty());

    w.move_to(Kind::Incident, incident, State::Resolved, &signed_in(BOB))
        .await?;
    let button = button("ViewPageAboutIncident", &incident.to_string());
    let pressed = chat.presses("U0ADA", OPS, &button, false);
    let late = said(&chat.answer_to(pressed).await?);
    assert!(
        late.starts_with("Incident #1 was already resolved by Bob Kahn at ")
            && late.ends_with(", so nobody was paged."),
        "{late}"
    );
    Ok(())
}

/// A press that moves a record on is answered by the channel, which shows it. Whoever comes too
/// late is told who was first, and whoever pressed on a message of their own is told it is done.
#[tokio::test]
async fn a_press_that_worked_adds_no_message() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let incident = w.open(Kind::Incident, Severity::Low, &[]).await?;
    let acknowledge = button("AcknowledgeIncident", &incident.to_string());
    chat.presses("U0BOB", OPS, &acknowledge, false).await?;
    let moved = || w.moved_by(Kind::Incident, incident, State::Acknowledged);
    until("acknowledged", || async {
        Ok(Some(moved().await?).filter(|moved| !moved.is_empty()))
    })
    .await?;
    chat.is_quiet().await;

    let late = chat.answer_to(chat.presses("U0ADA", OPS, &acknowledge, false));
    let late = said(&late.await?);
    let start = "✅ Incident #1 was already acknowledged by Bob Kahn at ";
    assert!(late.starts_with(start), "{late}");
    assert_eq!(moved().await?, [Some(BOB)]);

    let resolve = button("ResolveIncident", &incident.to_string());
    let done = chat.answer_to(chat.presses("U0ADA", OPS, &resolve, true));
    assert_eq!(said(&done.await?), "✅ You resolved Incident #1.");
    Ok(())
}

/// Whoever has not connected their account is asked to, by every button of a card, and is told
/// what to press again.
#[tokio::test]
async fn who_is_not_connected_is_asked_to_connect_by_a_card() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    let [incident, _, _, _, event] = w.one_of_each().await?;
    for (record, action_id, purpose, again) in [
        (
            incident,
            "ViewAddIncidentNote",
            "add a note to this incident",
            "press Add Note",
        ),
        (
            incident,
            "ViewChangeIncidentSeverity",
            "change the severity of this incident",
            "choose Change Severity from the menu",
        ),
        (
            incident,
            "ViewPageAboutIncident",
            "page someone about this incident",
            "choose Page Someone from the menu",
        ),
        (
            event,
            "ViewChangeScheduledMaintenanceState",
            "change the state of this maintenance event",
            "choose Change State from the menu",
        ),
    ] {
        let button = button(action_id, &record.id.to_string());
        let asked = chat.presses("U0FAY", OPS, &button, false);
        let asked = chat.answer_to(asked).await?;
        assert_eq!(asked["response_type"], "ephemeral");
        assert_eq!(
            said(&asked),
            format!("🔗 Connect your Slack account to {purpose}. It takes one click. Then {again} again.")
        );
        assert_eq!(titles(&asked), ["Connect Slack account"]);
        let link = buttons(&asked)[0]["url"].as_str().unwrap_or_default();
        assert!(
            link.starts_with(&format!("{SERVER}/dashboard/{PROJECT}/user-settings")),
            "{link}"
        );
    }
    assert!(chat.slack.sent("views.open").is_empty());
    Ok(())
}

/// While a product is switched off on the server, each button of its records' cards says so to
/// whoever presses it, and does nothing else: nobody is asked to connect an account for it.
#[tokio::test]
async fn a_card_of_a_product_that_is_switched_off_says_so() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::on_a_server_with("monitors", None).await?);
    let w = &chat.on_call;
    let [incident, alert, _, _, event] = w.one_of_each().await?;
    for (record, action_id, product) in [
        (incident, "AcknowledgeIncident", "Incidents"),
        (incident, "ResolveIncident", "Incidents"),
        (incident, "ViewAddIncidentNote", "Incidents"),
        (incident, "ViewExecuteIncidentOnCallPolicy", "Incidents"),
        (alert, "AcknowledgeAlert", "Alerts"),
        (
            event,
            "MarkScheduledMaintenanceAsOngoing",
            "Scheduled Maintenance",
        ),
    ] {
        let button = button(action_id, &record.id.to_string());
        let off = format!("{product} is switched off on this server. A server admin can switch");
        // Fay has connected no account.
        for account in ["U0ADA", "U0FAY"] {
            let told = chat.answer_to(chat.presses(account, OPS, &button, false));
            let told = told.await?;
            assert_eq!(told["response_type"], "ephemeral");
            assert!(said(&told).starts_with(&off), "{action_id}: {told}");
            assert!(buttons(&told).is_empty(), "{action_id}: {told}");
        }
    }
    w.settle().await;
    assert!(chat.slack.sent("views.open").is_empty());
    let acknowledged = w.moved_by(Kind::Incident, incident.id, State::Acknowledged);
    assert!(acknowledged.await?.is_empty());
    Ok(())
}

/// Every button a card or a message in Slack ever had, of this server and of older ones, does
/// something: it opens a form, or whoever presses it is told what came of it. Only one that nobody
/// knows any more is said to work no longer. Those that open a page ask nothing of the server.
#[tokio::test]
async fn every_button_ever_posted_is_answered() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    w.policy("Primary", &[(&[BOB], 5)]).await?;
    role(w, "Commander", true, false).await?;
    w.custom_field("Customer", "Text", "").await?;
    let records = w.one_of_each().await?;
    let mut presses: Vec<(String, Uuid)> = Vec::new();
    for record in records {
        let name = record.name;
        let mut of_record = vec![
            format!("ViewAdd{name}Note"),
            format!("ViewChange{name}State"),
        ];
        if name == "ScheduledMaintenance" {
            of_record.push("MarkScheduledMaintenanceAsOngoing".to_string());
            of_record.push("MarkScheduledMaintenanceAsComplete".to_string());
        } else {
            of_record.push(format!("ViewExecute{name}OnCallPolicy"));
            of_record.push(format!("Acknowledge{name}"));
            of_record.push(format!("Resolve{name}"));
        }
        presses.extend(of_record.into_iter().map(|action| (action, record.id)));
    }
    let [incident, alert, ..] = records;
    // Of an incident that is still open.
    let open = w.open(Kind::Incident, Severity::Low, &[]).await?;
    for (action_id, id) in [
        // What the cards of this server carried before.
        ("AddIncidentNote", incident.id),
        ("AddAlertNote", alert.id),
        ("ViewChangeIncidentSeverity", open),
        ("ViewAssignIncidentRole", open),
        ("ViewPageAboutIncident", open),
        ("ViewEditIncidentCustomFields", open),
        ("ViewApproveRemediation", open),
        ("DismissRemediation", open),
        ("ApprovePublicNote", open),
        ("ViewRejectPublicNote", open),
        ("ApproveSecurityPlaybookStep", open),
        ("ViewApproveSomeSecurityPlaybookStep", open),
        ("RejectSecurityPlaybookStep", open),
        ("/incident", open),
        ("/maintenance", open),
        ("PageSomeone", open),
        ("ShowOnCall", open),
        // One nobody knows any more.
        ("DeclareWar", open),
    ] {
        presses.push((action_id.to_string(), id));
    }
    let shown = || {
        let shown = ["views.open", "/answers", "chat.postEphemeral"];
        shown.map(|method| chat.slack.sent(method).len())
    };
    let told_it_is_unknown = || {
        let told = ["/answers", "chat.postEphemeral"].map(|method| chat.slack.sent(method));
        let told = told.iter().flatten();
        told.filter(|told| said(told).contains("no longer works"))
            .count()
    };
    let mut unknown = Vec::new();
    for (action_id, id) in &presses {
        let (before, told_before) = (shown(), told_it_is_unknown());
        let button = button(action_id, &id.to_string());
        chat.presses("U0ADA", OPS, &button, true).await?;
        until(&format!("an answer to {action_id}"), || async {
            Ok((shown() != before).then_some(()))
        })
        .await?;
        if told_it_is_unknown() > told_before {
            unknown.push(action_id.as_str());
        }
    }
    assert_eq!(unknown, ["DeclareWar"]);

    w.settle().await;
    let before = shown();
    for link in [
        "ViewIncident",
        "ViewAlert",
        "ViewIncidentEpisode",
        "ViewAlertEpisode",
        "ViewScheduledMaintenance",
        "ViewMonitor",
        "ViewOnCallPolicy",
        "JoinVideoCall",
        "ConnectSlackAccount",
        "OpenInOneUptime",
    ] {
        let link = button(link, &incident.id.to_string());
        chat.presses("U0ADA", OPS, &link, true).await?;
    }
    let mut elsewhere = button("open-1", "");
    elsewhere["url"] = json!(SERVER);
    chat.presses("U0ADA", OPS, &elsewhere, true).await?;
    w.settle().await;
    assert_eq!(shown(), before);
    Ok(())
}

/// Every form Slack ever showed is read when it is sent: it stays open with what is missing, or
/// closes, and whoever sent it is told what came of it.
#[tokio::test]
async fn every_form_ever_opened_is_answered() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    w.custom_field("Customer", "Text", "").await?;
    let records = w.one_of_each().await?;
    let mut forms: Vec<(String, Uuid)> = Vec::new();
    for record in records {
        let name = record.name;
        forms.push((format!("Submit{name}Note"), record.id));
        forms.push((format!("SubmitChange{name}State"), record.id));
        if name != "ScheduledMaintenance" {
            forms.push((format!("SubmitExecute{name}OnCallPolicy"), record.id));
        }
    }
    for form in [
        "SubmitChangeIncidentSeverity",
        "SubmitAssignIncidentRole",
        "SubmitEditIncidentCustomFields",
        "SubmitPageAboutIncident",
        "SubmitPageSomeone",
        "SubmitNewIncident",
        "SubmitNewScheduledMaintenance",
        "SubmitRejectPublicNote",
    ] {
        forms.push((form.to_string(), records[0].id));
    }
    for (form, id) in &forms {
        let told = chat.slack.sent("chat.postEphemeral").len();
        // As Node opened it in a channel: the record, and where the button was pressed.
        let metadata = json!({ "oneuptime": 1, "value": id, "channelId": OPS });
        let empty = Form(json!({ "callback_id": form, "private_metadata": metadata.to_string() }));
        let answer = chat
            .interacts(&empty.sent_with("U0ADA", &Map::new()))
            .await?;
        if answer["response_action"] == "errors" {
            continue;
        }
        // One that nothing can be asked again in says it beside the message.
        assert_eq!(answer, closed(), "{form}");
        chat.sent("chat.postEphemeral", told + 1).await?;
    }
    Ok(())
}
