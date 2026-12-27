//! What the card of an incident, an alert, an episode or a maintenance event asks for in Microsoft
//! Teams (#16990), from the press to what is written. The forms are those of Slack
//! (`slack_record_forms_pg`), posted as cards in the conversation: whoever is there sees them, can
//! send them, and is told what came of it.

use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::on_call_world::{
    run_sql, signed_in, Kind, Severity, State, TestResult, ADA, BOB, CAT, FAY, PROJECT,
};
use crate::roles_of_paged_people_pg::role;
use crate::teams_world::{buttons, offers, picks, said, told, Teams, OPS};

/// The fields of a form.
fn fields(form: &Value) -> impl Iterator<Item = &Value> {
    let body = form["body"].as_array().into_iter().flatten();
    body.filter(|element| element["id"].is_string())
}

/// What the fields of a form are called.
fn labels(form: &Value) -> Vec<&str> {
    let labels = fields(form).filter_map(|field| field["label"].as_str());
    labels.collect()
}

/// The field that says `label`.
fn named<'a>(form: &'a Value, label: &str) -> TestResult<&'a Value> {
    let field = fields(form).find(|field| field["label"] == label);
    Ok(field.ok_or_else(|| format!("no {label} on {form}"))?)
}

/// What the list that says `label` offers.
fn offered<'a>(form: &'a Value, label: &str) -> TestResult<Vec<&'a str>> {
    let id = named(form, label)?["id"].as_str().unwrap_or_default();
    Ok(offers(form, id))
}

/// What is picked in the list that says `label` as the form opens.
fn picked<'a>(form: &'a Value, label: &str) -> TestResult<Option<&'a str>> {
    let list = named(form, label)?;
    let mut choices = list["choices"].as_array().into_iter().flatten();
    let choice = choices.find(|choice| choice["value"] == list["value"]);
    Ok(choice.and_then(|choice| choice["title"].as_str()))
}

fn title_of(form: &Value) -> &str {
    form["body"][0]["text"].as_str().unwrap_or_default()
}

impl Teams {
    /// What `person` sees once they press `action` on a record's card in a channel: a form or an
    /// answer.
    async fn opens(&self, person: Uuid, action: &str, record: Uuid) -> TestResult<Value> {
        let mut activity = self.activity(person, OPS);
        activity["value"] = json!({ "action": action, "actionValue": record });
        let shown = self.microsoft.cards_in(OPS).len();
        self.deliver(&activity).await?;
        let mut cards = self.microsoft.cards_in(OPS);
        assert_eq!(cards.len(), shown + 1, "{action}: {cards:?}");
        Ok(cards.pop().ok_or("no answer")?)
    }

    /// `person` fills in these fields of a form, each by what it is called and a list by what is
    /// picked in it, and sends it: Teams sends every other field as it was. What they are told,
    /// and whether the form is still there.
    async fn sends(
        &self,
        person: Uuid,
        form: &Value,
        answers: &Value,
    ) -> TestResult<(String, bool)> {
        let as_it_was = |field: &Value| field.get("value").cloned().unwrap_or(json!(""));
        let mut sent: Map<String, Value> = fields(form)
            .filter_map(|field| Some((field["id"].as_str()?.to_string(), as_it_was(field))))
            .collect();
        for (label, answer) in answers.as_object().into_iter().flatten() {
            let field = named(form, label)?;
            let id = field["id"].as_str().unwrap_or_default();
            let titles: Vec<&str> = match answer {
                Value::Array(titles) => titles.iter().filter_map(Value::as_str).collect(),
                answer => answer.as_str().into_iter().collect(),
            };
            let is_list = field["choices"].is_array();
            let answer = if is_list {
                picks(form, id, &titles)
            } else {
                answer.clone()
            };
            sent.insert(id.to_string(), answer);
        }
        let submit = buttons(form);
        assert_eq!(submit.len(), 1, "{form}");
        self.press(person, OPS, form, (submit[0], Value::Object(sent)))
            .await?;
        let cards = self.microsoft.cards_in(OPS);
        let answer = cards.last().ok_or("no answer")?;
        Ok((told(answer), cards.contains(form)))
    }

    /// The same of a form that does what it asks, which takes it away.
    async fn does(&self, person: Uuid, form: &Value, answers: &Value) -> TestResult<String> {
        let (told, is_still_there) = self.sends(person, form, answers).await?;
        assert!(!is_still_there, "{told}: {form}");
        Ok(told)
    }
}

/// Every entry of the menu of an incident's card opens its form, about that incident.
#[tokio::test]
async fn every_entry_of_an_incidents_menu_opens_its_form_in_teams() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    role(w, "Incident Commander", true, false).await?;
    w.custom_field("Customer", "Text", "").await?;
    w.open(Kind::Incident, Severity::Critical, &[]).await?;
    let card = teams.ask(ADA, OPS, "incident 1").await?;
    let is_in_menu = |title: &&str| {
        let actions = card["actions"].as_array().into_iter().flatten();
        let mut in_menu = actions.filter(|action| action["mode"] == "secondary");
        in_menu.any(|action| action["title"] == *title)
    };
    let mut opened = Vec::new();
    for entry in buttons(&card).into_iter().filter(is_in_menu) {
        teams.press(ADA, OPS, &card, (entry, json!({}))).await?;
        let form = teams.microsoft.cards_in(OPS).pop().ok_or("no form")?;
        assert!(
            entry == "➡️ Change Incident State" || said(&form).contains("#1 Checkout down"),
            "{entry}: {form}"
        );
        let asks = labels(&form).join(", ");
        opened.push([entry.to_string(), title_of(&form).to_string(), asks]);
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
/// one picked for whoever sent the card. One left empty stays, to be filled in.
#[tokio::test]
async fn a_note_is_added_to_every_kind_of_record_in_teams() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    // Ada opened the card, and Bob sends it: the note is his.
    let whose = [("Rolled **back**".to_string(), Some(BOB))];
    for (record, noun) in w.one_of_each().await?.into_iter().zip([
        "incident",
        "alert",
        "incident episode",
        "alert episode",
        "maintenance event",
    ]) {
        let opens = format!("ViewAdd{}Note", record.name);
        let form = teams.opens(ADA, &opens, record.id).await?;
        let left_empty = teams.sends(BOB, &form, &json!({})).await?;
        if record.states.0 == "AlertState" {
            assert_eq!(title_of(&form), "Add Private Note", "{record:?}");
            assert_eq!(labels(&form), ["Note"]);
            let asks = "Type a note, then press Submit again.";
            assert_eq!(left_empty, (asks.to_string(), true));
            let note = json!({ "Note": "Rolled **back**" });
            let told = teams.does(BOB, &form, &note).await?;
            assert!(
                told.starts_with("📄 You added a private note to Alert"),
                "{told}"
            );
            assert_eq!(w.notes(record, "Internal", 1).await?, whose, "{record:?}");
            continue;
        }
        assert_eq!(title_of(&form), "Add Note", "{record:?}");
        assert_eq!(labels(&form), ["Note Type", "Note"]);
        let asks = "Pick a note type and type a note, then press Submit again.";
        assert_eq!(left_empty, (asks.to_string(), true));
        let public = "Public Note (Will be posted on Status Page)";
        let private = format!("Private Note (Only people who can see the {noun} can read it)");
        assert_eq!(offered(&form, "Note Type")?, [public, private.as_str()]);
        let mut form = form;
        for (kind, which, title) in [
            ("Public", "public", public),
            ("Internal", "private", &private),
        ] {
            if kind == "Internal" {
                form = teams.opens(ADA, &opens, record.id).await?;
            }
            let note = json!({ "Note Type": title, "Note": "Rolled **back**" });
            let told = teams.does(BOB, &form, &note).await?;
            let start = format!("📄 You added a {which} note to ");
            assert!(told.starts_with(&start), "{told}");
            assert_eq!(w.notes(record, kind, 1).await?, whose, "{record:?}");
        }
        for kind in ["Public", "Internal"] {
            assert_eq!(w.notes(record, kind, 1).await?.len(), 1, "{record:?}");
        }
    }
    Ok(())
}

/// A private incident takes private notes only, and says so.
#[tokio::test]
async fn a_private_incident_takes_private_notes_only_in_teams() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    let [incident, ..] = w.one_of_each().await?;
    let opened_before = teams.opens(ADA, "ViewAddIncidentNote", incident.id).await?;
    let owns = json!({ "projectId": PROJECT, "incidentId": incident.id, "userId": ADA });
    w.create_row("IncidentOwnerUser", owns).await?;
    w.change("Incident", incident.id, json!({ "isPrivate": true }))
        .await?;

    let form = teams.opens(ADA, "ViewAddIncidentNote", incident.id).await?;
    assert_eq!(labels(&form), ["Note"]);
    let says = said(&form);
    assert!(
        says.starts_with("Add Private Note\n\n🔒 This incident is private, so this note is private too: only the people who can see the incident can read it."),
        "{says}"
    );
    // A card from before asks for a public note, which becomes a private one.
    let public = "Public Note (Will be posted on Status Page)";
    let note = json!({ "Note Type": public, "Note": "It was us." });
    assert_eq!(
        teams.does(ADA, &opened_before, &note).await?,
        "📄 You added a private note to Incident #1. The incident is private, so public notes cannot be added to it."
    );
    assert_eq!(
        w.notes(incident, "Internal", 1).await?,
        [("It was us.".to_string(), Some(ADA))]
    );
    assert_eq!(w.count("IncidentPublicNote").await?, 0);
    Ok(())
}

/// A public note that somebody has to approve first is held back, and whoever wrote it is told
/// whom it waits for.
#[tokio::test]
async fn a_public_note_from_teams_that_waits_for_approval_says_for_whom() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    let [incident, ..] = w.one_of_each().await?;
    let step = json!({
        "projectId": PROJECT, "eventType": "Incident", "name": "Legal",
        "approverUsers": [{ "_id": BOB }], "approverTeams": [],
    });
    w.create_row("PublicNoteApprovalStep", step).await?;
    let is_asked = r#"UPDATE "Project" SET "requireApprovalForIncidentPublicNotes" = TRUE"#;
    run_sql(&w.pool, is_asked.to_string()).await?;

    let form = teams.opens(ADA, "ViewAddIncidentNote", incident.id).await?;
    let public = "Public Note (Posted on Status Page once approved)";
    assert_eq!(offered(&form, "Note Type")?[0], public);
    let note = json!({ "Note Type": public, "Note": "We are on it." });
    assert_eq!(
        teams.does(ADA, &form, &note).await?,
        "⏳ Sent for approval: your public note on Incident #1 is published on status pages once it is approved. It waits for Legal: Bob Kahn."
    );
    let is_published: Vec<bool> =
        sqlx::query_scalar(r#"SELECT "isPublished" FROM "IncidentPublicNote""#)
            .fetch_all(&w.pool)
            .await?;
    assert_eq!(is_published, [false]);
    Ok(())
}

/// Change State offers every state after the one a record is in, also those the project added,
/// and moves the record there for whoever sent the card.
#[tokio::test]
async fn a_record_is_moved_to_any_later_state_in_teams() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    for (record, (title, label)) in w.one_of_each().await?.into_iter().zip([
        ("Change Incident State", "Incident State"),
        ("Change Alert State", "Alert State"),
        ("Change Episode State", "Episode State"),
        ("Change Episode State", "Episode State"),
        ("Change Maintenance State", "Scheduled Maintenance State"),
    ]) {
        let later = match record.name {
            "ScheduledMaintenance" => ["Ongoing", "Ended", "Completed"],
            _ => ["Acknowledged", "Investigating", "Resolved"],
        };
        let opens = format!("ViewChange{}State", record.name);
        let form = teams.opens(ADA, &opens, record.id).await?;
        assert_eq!(title_of(&form), title);
        assert_eq!(labels(&form), [label]);
        assert_eq!(offered(&form, label)?, later);
        assert_eq!(buttons(&form), ["Change"]);
        let asks = "Pick a state, then press Change again.".to_string();
        let left_empty = teams.sends(BOB, &form, &json!({})).await?;
        assert_eq!(left_empty, (asks, true));
        let told = teams.does(BOB, &form, &json!({ label: later[1] })).await?;
        assert!(told.starts_with("➡️ You moved "), "{told}");
        assert!(told.ends_with(&format!(" to {}.", later[1])), "{told}");
        let moved = w.who_moved(record, later[1]).await?;
        assert_eq!(moved, Some(BOB), "{record:?}");
        // The next form starts from there.
        let form = teams.opens(ADA, &opens, record.id).await?;
        assert_eq!(offered(&form, label)?, later[2..]);
    }
    Ok(())
}

/// Execute On-Call Policy starts each policy that was picked for whoever sent the card, and pages
/// its people. Once the record is resolved, it says so and pages nobody.
#[tokio::test]
async fn the_policies_picked_in_teams_page_their_people() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    w.policy("Primary", &[(&[BOB], 5)]).await?;
    w.policy("Database", &[(&[CAT], 5)]).await?;
    let label = "On-Call Policies";
    for kind in Kind::ALL {
        let record = w.open(kind, Severity::Low, &[]).await?;
        let opens = format!("ViewExecute{}OnCallPolicy", kind.table());
        let form = teams.opens(ADA, &opens, record).await?;
        assert_eq!(title_of(&form), "Execute On-Call Policy");
        assert_eq!(labels(&form), [label]);
        assert_eq!(offered(&form, label)?, ["Database", "Primary"]);
        assert_eq!(buttons(&form), ["Execute"]);
        let asks = "Pick at least one on-call policy, then press Execute again.".to_string();
        let left_empty = teams.sends(ADA, &form, &json!({})).await?;
        assert_eq!(left_empty, (asks, true));
        let both = json!({ label: ["Primary", "Database"] });
        assert_eq!(
            teams.does(ADA, &form, &both).await?,
            "✅ 2 on-call policies started."
        );
        assert_eq!(w.paged(kind, record, 2).await?, ["Bob", "Cat"], "{kind:?}");
        let runs = w.runs(kind, record).await?;
        let mut policies: Vec<&str> = runs.iter().map(|run| run.policy.as_str()).collect();
        policies.sort_unstable();
        assert_eq!(policies, ["Database", "Primary"]);

        // A card that is still there, and the button.
        let form = teams.opens(ADA, &opens, record).await?;
        let bob = signed_in(BOB);
        w.move_to(kind, record, State::Resolved, &bob).await?;
        let primary = json!({ label: ["Primary"] });
        let (late, is_still_there) = teams.sends(ADA, &form, &primary).await?;
        assert!(is_still_there);
        assert!(
            late.contains(" was already resolved by Bob Kahn at ")
                && late.ends_with(", so no on-call policy was started."),
            "{late}"
        );
        let pressed = teams.opens(ADA, &opens, record).await?;
        assert_eq!(told(&pressed), late);
        assert_eq!(w.runs(kind, record).await?.len(), 2);
    }
    Ok(())
}

/// Change Severity opens with the severity the incident has, and gives it the one picked. Assign
/// Role gives somebody a role on it, and one that takes one person moves to them.
#[tokio::test]
async fn an_incident_gets_its_severity_and_its_people_in_teams() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    role(w, "Responder", false, true).await?;
    role(w, "Commander", true, false).await?;
    let incident = w.open(Kind::Incident, Severity::Critical, &[]).await?;
    let severity = "Incident Severity";
    let form = teams.opens(ADA, "ViewChangeIncidentSeverity", incident);
    let form = form.await?;
    assert_eq!(said(&form), "Change Severity\n\n🚨 #1 Checkout down");
    assert_eq!(offered(&form, severity)?, ["Critical", "Low"]);
    assert_eq!(picked(&form, severity)?, Some("Critical"));
    assert_eq!(
        teams.does(ADA, &form, &json!({ severity: "Low" })).await?,
        "⚠️ Incident #1 is now Low."
    );
    let low = json!(Kind::Incident.severity(Severity::Low));
    w.incident_has(incident, "incidentSeverityId", &low).await?;
    // Left as it is, nothing is written.
    let form = teams.opens(ADA, "ViewChangeIncidentSeverity", incident);
    let form = form.await?;
    assert_eq!(picked(&form, severity)?, Some("Low"));
    assert_eq!(
        teams.does(ADA, &form, &json!({})).await?,
        "Incident #1 is already Low. Nothing changed."
    );

    let opens = "ViewAssignIncidentRole";
    let form = teams.opens(ADA, opens, incident).await?;
    // The primary role first, and whoever asks.
    assert_eq!(offered(&form, "Role")?, ["Commander", "Responder"]);
    let people = offered(&form, "Person")?;
    assert_eq!(people[..2], ["Ada Lovelace (you)", "Bob Kahn"]);
    assert_eq!(picked(&form, "Role")?, Some("Commander"));
    assert_eq!(picked(&form, "Person")?, Some("Ada Lovelace (you)"));
    assert_eq!(buttons(&form), ["Assign"]);
    let nobody = json!({ "Role": [], "Person": [] });
    let asks = "Pick a role and pick a person, then press Assign again.".to_string();
    assert_eq!(teams.sends(ADA, &form, &nobody).await?, (asks, true));
    assert_eq!(
        teams
            .does(ADA, &form, &json!({ "Person": "Bob Kahn" }))
            .await?,
        "👤 Bob Kahn is now Commander on Incident #1."
    );
    let is_held_by = |role: &str, person: &str, by| (role.to_string(), person.to_string(), by);
    let held = w.holders(incident, &[("Commander", "Bob")]).await?;
    assert_eq!(held, [is_held_by("Commander", "Bob", Some(ADA))]);

    let form = teams.opens(BOB, opens, incident).await?;
    let who = said(&form);
    assert!(who.contains("👤 Commander: Bob Kahn"), "{who}");
    assert_eq!(
        teams
            .does(BOB, &form, &json!({ "Person": "Cat Stevens" }))
            .await?,
        "👤 Cat Stevens is now Commander on Incident #1, in place of Bob Kahn."
    );
    w.holders(incident, &[("Commander", "Cat")]).await?;
    Ok(())
}

/// Edit Custom Fields asks for every field of the project's, filled in with what the incident
/// holds. What a field does not take is said, and nothing is written; what was changed is.
#[tokio::test]
async fn custom_fields_are_filled_in_in_teams() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    let incident = w.open(Kind::Incident, Severity::Low, &[]).await?;
    let opens = "ViewEditIncidentCustomFields";
    assert_eq!(
        told(&teams.opens(ADA, opens, incident).await?),
        "This project has no incident custom fields yet. Add them in OneUptime under Incidents → Settings → Fields & Workflow → Custom Fields."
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

    let form = teams.opens(ADA, opens, incident).await?;
    assert_eq!(
        labels(&form),
        [
            "Customer",
            "Users",
            "Region",
            "Due",
            "Called at",
            "Time in UTC"
        ]
    );
    assert_eq!(named(&form, "Customer")?["value"], "Initech");
    assert_eq!(named(&form, "Users")?["value"], 12);
    assert_eq!(picked(&form, "Region")?, Some("EU"));
    let wrong = json!({ "Users": "many", "Time in UTC": "08:00", "Region": "US" });
    let (corrects, is_still_there) = teams.sends(ADA, &form, &wrong).await?;
    assert!(is_still_there);
    assert!(
        corrects.starts_with("Nothing was saved. Fix these, then press Save again:\n\n")
            && corrects.contains("Users: Enter a number.")
            && corrects.contains("Called at: "),
        "{corrects}"
    );
    w.incident_has(incident, "customFields", &held).await?;
    // Bob changed another field while the card was there.
    let meanwhile = json!({ "Customer": "Hooli", "Region": "EU", "Users": 12 });
    w.change("Incident", incident, json!({ "customFields": meanwhile }))
        .await?;
    let answers = json!({
        "Users": "1200", "Region": "US", "Due": "2026-10-15", "Called at": "2026-10-15",
        "Time in UTC": "08:00",
    });
    assert_eq!(
        teams.does(ADA, &form, &answers).await?,
        "📝 Updated Users, Region, Due and Called at on Incident #1."
    );
    let now = json!({
        "Customer": "Hooli", "Users": 1200, "Region": "US", "Due": "2026-10-15",
        "Called at": "2026-10-15T08:00:00.000Z",
    });
    w.incident_has(incident, "customFields", &now).await?;
    Ok(())
}

/// Page Someone on an incident's card pages about that incident.
#[tokio::test]
async fn somebody_is_paged_about_the_incident_of_a_card_in_teams() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    let incident = w.open(Kind::Incident, Severity::Low, &[]).await?;
    let form = teams.opens(ADA, "ViewPageAboutIncident", incident).await?;
    let look = "Please look at this.";
    teams
        .submit(ADA, OPS, &form, (&["Person · Bob Kahn"], look))
        .await?;
    assert_eq!(w.paged(Kind::Incident, incident, 1).await?, ["Bob"]);
    assert_eq!(w.count("Alert").await?, 0);
    let shown = teams.microsoft.said_in(OPS);
    assert!(
        shown.last().is_some_and(|told| told.contains("Bob Kahn")),
        "{shown:?}"
    );

    w.move_to(Kind::Incident, incident, State::Resolved, &signed_in(BOB))
        .await?;
    let late = teams.opens(ADA, "ViewPageAboutIncident", incident).await?;
    let late = told(&late);
    assert!(
        late.starts_with("Incident #1 was already resolved by Bob Kahn at ")
            && late.ends_with(", so nobody was paged."),
        "{late}"
    );
    Ok(())
}

/// Whoever has not connected their account is asked to, by every button of a card, and is told
/// what to press again.
#[tokio::test]
async fn who_is_not_connected_is_asked_to_connect_by_a_card_in_teams() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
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
            "ViewAssignIncidentRole",
            "assign a role on this incident",
            "choose Assign Role from the menu",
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
        let asked = teams.opens(FAY, action_id, record.id).await?;
        let says = told(&asked);
        assert!(
            says.contains(&format!(
                "Connect your Microsoft Teams account to {purpose}."
            )) && says.ends_with(&format!("{again} again.")),
            "{says}"
        );
        assert_eq!(buttons(&asked), ["Connect Microsoft Teams account"]);
    }
    Ok(())
}

/// While a product is switched off on the server, each button of its records' cards says so to
/// whoever presses it, connected or not, and does nothing else.
#[tokio::test]
async fn a_card_of_a_product_that_is_switched_off_says_so_in_teams() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::on_a_server_with("monitors", None).await?);
    let w = &teams.on_call;
    let [incident, alert, ..] = w.one_of_each().await?;
    for (record, action_id, product) in [
        (incident, "AcknowledgeIncident", "Incidents"),
        (incident, "ResolveIncident", "Incidents"),
        (incident, "ViewAddIncidentNote", "Incidents"),
        (alert, "AcknowledgeAlert", "Alerts"),
    ] {
        let off = format!("{product} is switched off on this server. A server admin can switch");
        for person in [ADA, FAY] {
            let answer = teams.opens(person, action_id, record.id).await?;
            assert!(told(&answer).starts_with(&off), "{action_id}: {answer}");
            assert!(buttons(&answer).is_empty(), "{action_id}: {answer}");
        }
    }
    let acknowledged = w.moved_by(Kind::Incident, incident.id, State::Acknowledged);
    assert!(acknowledged.await?.is_empty());
    Ok(())
}

/// Every button and every card in Teams that asks something of the server is answered: with a
/// form, or by telling whoever pressed what came of it. Those of older cards do what they said.
#[tokio::test]
async fn every_card_ever_posted_in_teams_is_answered() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    w.policy("Primary", &[(&[BOB], 5)]).await?;
    role(w, "Commander", true, false).await?;
    w.custom_field("Customer", "Text", "").await?;
    let mut presses: Vec<(String, Uuid)> = Vec::new();
    for record in w.one_of_each().await? {
        let name = record.name;
        let mut of_record = vec![
            format!("ViewAdd{name}Note"),
            format!("Submit{name}Note"),
            format!("ViewChange{name}State"),
            format!("SubmitChange{name}State"),
        ];
        if name == "ScheduledMaintenance" {
            of_record.push("MarkAsOngoing".to_string());
            of_record.push("MarkAsComplete".to_string());
        } else {
            of_record.push(format!("ViewExecute{name}OnCallPolicy"));
            of_record.push(format!("SubmitExecute{name}OnCallPolicy"));
            of_record.push(format!("Acknowledge{name}"));
            of_record.push(format!("Resolve{name}"));
        }
        if name != "ScheduledMaintenance" && name != "Incident" {
            // What older cards called it.
            of_record.push(format!("Ack{name}"));
        }
        presses.extend(of_record.into_iter().map(|action| (action, record.id)));
    }
    let open = w.open(Kind::Incident, Severity::Low, &[]).await?;
    for action in [
        "ViewChangeIncidentSeverity",
        "SubmitChangeIncidentSeverity",
        "ViewAssignIncidentRole",
        "SubmitAssignIncidentRole",
        "ViewEditIncidentCustomFields",
        "SubmitEditIncidentCustomFields",
        "ViewPageAboutIncident",
        "SubmitPageAboutIncident",
    ] {
        presses.push((action.to_string(), open));
    }
    for (action, id) in &presses {
        let answer = teams.opens(ADA, action, *id).await?;
        let says = said(&answer);
        assert!(!says.is_empty(), "{action}: {answer}");
        assert!(!says.contains("no longer works"), "{action}: {says}");
    }
    // One nobody knows any more is not met with silence either.
    let unknown = teams.opens(ADA, "DeclareWar", open).await?;
    assert_eq!(
        told(&unknown),
        "This button no longer works. Open the record in OneUptime instead."
    );
    Ok(())
}
