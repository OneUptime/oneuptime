//! What a press on a record's card in Microsoft Teams is answered with (#16932): what it did,
//! who was first and when for whoever comes too late, and for somebody whose account is not
//! connected the button that connects it and does what they pressed.

use chrono::{DateTime, SecondsFormat, Utc};
use ou_notifications::connect_requests::{peek_connect_request, WorkspacePendingActionKind};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::on_call_world::{Kind, Severity, TestResult, ADA, BOB, FAY, PROJECT};
use crate::teams_world::{accounts, buttons, told, Teams, OPS};

const ACKNOWLEDGE: &str = "👀 Acknowledge Incident";
const RESOLVE: &str = "✅ Resolve Incident";

impl Teams {
    /// `person` presses `button` on a record's `card`. What the bot answers under it.
    async fn pressed(&self, person: Uuid, card: &Value, button: &str) -> TestResult<String> {
        self.press(person, OPS, card, (button, json!({}))).await?;
        let cards = self.microsoft.cards_in(OPS);
        Ok(cards.last().map(told).ok_or("no answer")?)
    }

    /// When the incident got the state it is in, as a card writes the time.
    async fn moved_at(&self, incident: Uuid) -> TestResult<String> {
        let at: DateTime<Utc> = sqlx::query_scalar(
            r#"SELECT MAX("startsAt") FROM "IncidentStateTimeline" WHERE "incidentId" = $1"#,
        )
        .bind(incident)
        .fetch_one(&self.on_call.pool)
        .await?;
        let at = at.to_rfc3339_opts(SecondsFormat::Secs, true);
        Ok(format!("{{{{TIME({at})}}}}"))
    }

    async fn changes_of(&self, incident: Uuid) -> TestResult<i64> {
        let count = r#"SELECT COUNT(*) FROM "IncidentStateTimeline" WHERE "incidentId" = $1"#;
        let count = sqlx::query_scalar(count).bind(incident);
        Ok(count.fetch_one(&self.on_call.pool).await?)
    }
}

#[tokio::test]
async fn whoever_presses_too_late_is_told_who_was_first_and_when() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    let incident = w.open(Kind::Incident, Severity::Critical, &[]).await?;
    let card = teams.ask(ADA, OPS, "incident 1").await?;

    let done = teams.pressed(ADA, &card, ACKNOWLEDGE).await?;
    assert_eq!(done, "✅ You acknowledged Incident #1.");
    let at = teams.moved_at(incident).await?;
    let changes = teams.changes_of(incident).await?;
    let late = teams.pressed(BOB, &card, ACKNOWLEDGE).await?;
    assert_eq!(
        late,
        format!("✅ Incident #1 was already acknowledged by Ada Lovelace at {at}.")
    );
    assert_eq!(teams.changes_of(incident).await?, changes);

    let done = teams.pressed(BOB, &card, RESOLVE).await?;
    assert_eq!(done, "✅ You resolved Incident #1.");
    let at = teams.moved_at(incident).await?;
    // Also an acknowledgement comes too late for an incident that is resolved.
    for button in [ACKNOWLEDGE, RESOLVE] {
        let late = teams.pressed(ADA, &card, button).await?;
        assert_eq!(
            late,
            format!("✅ Incident #1 was already resolved by Bob Kahn at {at}.")
        );
    }
    Ok(())
}

#[tokio::test]
async fn whoever_is_not_connected_connects_for_what_they_pressed() -> TestResult {
    let teams = ou_testkit::or_skip!(Teams::new().await?);
    let w = &teams.on_call;
    let incident = w.open(Kind::Incident, Severity::Critical, &[]).await?;
    let card = teams.ask(ADA, OPS, "incident 1").await?;
    let changes = teams.changes_of(incident).await?;

    let asked = teams.pressed(FAY, &card, ACKNOWLEDGE).await?;
    assert_eq!(
        asked,
        "🔗 Connect your Microsoft Teams account to acknowledge this incident. It takes one click, and OneUptime acknowledges it for you as soon as you're connected."
    );
    assert_eq!(teams.changes_of(incident).await?, changes);

    // What the button leads to is kept for them: the settings page finishes it.
    let cards = teams.microsoft.cards_in(OPS);
    let prompt = cards.last().ok_or("no card")?;
    assert_eq!(buttons(prompt), ["Connect Microsoft Teams account"]);
    let url = prompt["actions"][0]["url"].as_str().unwrap_or_default();
    let (page, token) = url.split_once("?connect=").ok_or(url)?;
    assert_eq!(
        page,
        format!(
            "https://oneuptime.example.com/dashboard/{PROJECT}/user-settings/microsoft-teams-integration"
        )
    );
    let (now, project) = (Utc::now(), PROJECT.to_string());
    let kept = peek_connect_request(&*teams.cache, now, token, "MicrosoftTeams", &project).await;
    let kept = kept.ok_or("nothing is kept")?;
    assert_eq!(kept.workspace_user_id, accounts(FAY).1);
    let action = kept.pending_action.ok_or("nothing to finish")?;
    assert_eq!(action.kind, WorkspacePendingActionKind::Acknowledge);
    assert_eq!(action.event_type, "Incident");
    assert_eq!(action.event_id, incident.to_string());
    let place = kept.teams.ok_or("no place to answer in")?;
    assert_eq!(place.conversation_type.as_deref(), Some("channel"));
    assert!(place.conversation_id.starts_with(OPS.id()), "{place:?}");
    Ok(())
}
