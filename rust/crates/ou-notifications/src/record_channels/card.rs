//! What follows a record's Created message in its channels: who is on it, the state it is in, and
//! its buttons (Node's `*WorkspaceMessages.get*CreateMessageBlocks` and
//! `WorkspaceRecordAnnouncementCard`).
//!
//! Only buttons this server answers are drawn across Slack, Microsoft Teams, Mattermost, and
//! Matrix: Acknowledge/Resolve/Mark as Ongoing/Mark as Completed, Add Note (for incidents and
//! alerts), and the dashboard View link.

use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord, WorkspaceType};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool, Row};
use uuid::Uuid;

use super::card_lines::CardLines;
use super::record::{dashboard_link, state_columns};
use crate::workspace_bot_posts::{PostBlock, PostButton};

/// The state a record's Created card shows, as its last edit was told it
/// (`WorkspaceLiveMessageCardState`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub(crate) struct CardState {
    pub(crate) name: Option<String>,
    pub(crate) emoji: Option<String>,
    /// Acknowledged, or a maintenance event that is ongoing.
    pub(crate) is_under_way: bool,
    /// Resolved, or a maintenance event that has ended.
    pub(crate) is_over: bool,
    /// The state records of its kind are created in.
    pub(crate) is_first: bool,
}

impl CardState {
    /// The state as a card shows it. A record's Created message names the state it was created in,
    /// so its card says it only once the record was in another (`has_shown`).
    pub(crate) fn shown(&self, has_shown: bool) -> Self {
        let mut state = self.clone();
        if self.is_first && !has_shown {
            state.name = None;
            state.emoji = None;
        }
        state
    }

    /// As it is kept with a post of the card, in Node's words.
    pub(crate) fn to_json(&self, event_type: WorkspaceEventType) -> Value {
        let (under_way, over) = if event_type == WorkspaceEventType::ScheduledMaintenance {
            ("isOngoing", "isEnded")
        } else {
            ("isAcknowledged", "isResolved")
        };
        let mut json = Map::new();
        if let Some(name) = &self.name {
            json.insert("stateName".to_string(), json!(name));
        }
        if let Some(emoji) = &self.emoji {
            json.insert("stateEmoji".to_string(), json!(emoji));
        }
        json.insert(under_way.to_string(), json!(self.is_under_way));
        json.insert(over.to_string(), json!(self.is_over));
        Value::Object(json)
    }

    /// The state a kept post of the card showed; a card never edited showed none.
    pub(crate) fn from_json(json: Option<&Value>) -> Self {
        let text = |key: &str| {
            json.and_then(|json| json.get(key))
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        let is = |keys: [&str; 2]| {
            keys.iter().any(|key| {
                json.and_then(|json| json.get(*key))
                    .and_then(Value::as_bool)
                    == Some(true)
            })
        };
        Self {
            name: text("stateName"),
            emoji: text("stateEmoji"),
            is_under_way: is(["isAcknowledged", "isOngoing"]),
            is_over: is(["isResolved", "isEnded"]),
            is_first: false,
        }
    }
}

/// The state a record is in; none for a record without states, or one that is gone.
///
/// A state of the project's own counts as the built-in one it is placed at or after: "Reviewing"
/// after Ended is over.
pub(crate) async fn read_state(
    pool: &PgPool,
    record: &WorkspaceRecord,
) -> Result<Option<CardState>, sqlx::Error> {
    let (Some((table, column, states)), Ok(id)) = (
        state_columns(record.event_type),
        Uuid::try_parse(&record.id),
    ) else {
        return Ok(None);
    };
    let is_maintenance = record.event_type == WorkspaceEventType::ScheduledMaintenance;
    let (first, under_way, over) = if is_maintenance {
        ("isScheduledState", "isOngoingState", "isEndedState")
    } else {
        ("isCreatedState", "isAcknowledgedState", "isResolvedState")
    };
    let reached = |flag: &str| {
        format!(
            r#"COALESCE(s."{flag}" OR s."order" >= (
                   SELECT MIN(b."order") FROM "{states}" b
                   WHERE b."projectId" = s."projectId" AND b."{flag}"
                     AND b."deletedAt" IS NULL), FALSE)"#
        )
    };
    let row = sqlx::query(AssertSqlSafe(format!(
        r#"SELECT s."name"::text AS "name", COALESCE(s."{first}", FALSE) AS "isFirst",
                  {} AS "isUnderWay", {} AS "isOver", {} AS "isComplete"
           FROM "{table}" r JOIN "{states}" s ON s."_id" = r."{column}"
           WHERE r."_id" = $1 AND r."deletedAt" IS NULL"#,
        reached(under_way),
        reached(over),
        reached("isResolvedState"),
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let is_first: bool = row.try_get("isFirst")?;
    let is_complete: bool = row.try_get("isComplete")?;
    let is_over = is_complete || row.try_get::<bool, _>("isOver")?;
    let is_under_way: bool = row.try_get("isUnderWay")?;
    let emoji = match (is_maintenance, is_complete, is_over, is_under_way) {
        (_, true, ..) => "✅",
        (true, _, true, _) => "➡️",
        (true, _, _, true) => "⏳",
        (true, ..) => "🕒",
        (false, _, _, true) => "👀",
        (false, ..) if is_first => "🔴",
        _ => "➡️",
    };
    Ok(Some(CardState {
        name: row.try_get("name")?,
        emoji: Some(emoji.to_string()),
        is_under_way: is_under_way && !(is_maintenance && is_over),
        is_over,
        is_first,
    }))
}

/// A kind of record's buttons: how each is titled, and what a press of it asks for.
struct Buttons {
    start: Option<(&'static str, &'static str)>,
    finish: Option<(&'static str, &'static str)>,
    add_note: Option<&'static str>,
    view: (&'static str, &'static str),
}

fn buttons_of(event_type: WorkspaceEventType) -> Buttons {
    let view_only = |view| Buttons {
        start: None,
        finish: None,
        add_note: None,
        view,
    };
    match event_type {
        WorkspaceEventType::Incident => Buttons {
            start: Some(("👀 Acknowledge Incident", "AcknowledgeIncident")),
            finish: Some(("✅ Resolve Incident", "ResolveIncident")),
            add_note: Some("AddIncidentNote"),
            view: ("🔗 View Incident", "ViewIncident"),
        },
        WorkspaceEventType::Alert => Buttons {
            start: Some(("👀 Acknowledge Alert", "AcknowledgeAlert")),
            finish: Some(("✅ Resolve Alert", "ResolveAlert")),
            add_note: Some("AddAlertNote"),
            view: ("🔗 View Alert", "ViewAlert"),
        },
        WorkspaceEventType::IncidentEpisode => Buttons {
            start: Some(("👀 Acknowledge Episode", "AcknowledgeIncidentEpisode")),
            finish: Some(("✅ Resolve Episode", "ResolveIncidentEpisode")),
            add_note: None,
            view: ("🔗 View Episode", "ViewIncidentEpisode"),
        },
        WorkspaceEventType::AlertEpisode => Buttons {
            start: Some(("👀 Acknowledge Episode", "AcknowledgeAlertEpisode")),
            finish: Some(("✅ Resolve Episode", "ResolveAlertEpisode")),
            add_note: None,
            view: ("🔗 View Episode", "ViewAlertEpisode"),
        },
        WorkspaceEventType::ScheduledMaintenance => Buttons {
            start: Some(("⌛ Mark as Ongoing", "MarkAsOngoing")),
            finish: Some(("✅ Mark as Completed", "MarkAsComplete")),
            add_note: None,
            view: ("🔗 View Event", "ViewScheduledMaintenance"),
        },
        WorkspaceEventType::OnCallDutyPolicy => {
            view_only(("🔗 View On-Call Policy", "ViewOnCallPolicy"))
        }
        _ => view_only(("🔗 View Monitor", "ViewMonitor")),
    }
}

/// A record's buttons in a workspace: what moves it on first, as the next thing to press, and
/// nothing that is done already.
pub(crate) fn buttons(
    _workspace: WorkspaceType,
    record: &WorkspaceRecord,
    state: &CardState,
    base_url: &str,
) -> Vec<PostButton> {
    let of = buttons_of(record.event_type);
    let button = |(title, action_id): (&str, &str), is_primary: bool| PostButton {
        title: title.to_string(),
        action_id: action_id.to_string(),
        value: record.id.clone(),
        url: None,
        is_primary,
    };
    let mut buttons = Vec::new();
    if let Some(start) = of.start.filter(|_| !state.is_over && !state.is_under_way) {
        buttons.push(button(start, true));
    }
    if let Some(finish) = of.finish.filter(|_| !state.is_over) {
        buttons.push(button(finish, state.is_under_way));
    }
    if let Some(add_note) = of.add_note {
        buttons.push(button(("📄 Add Note", add_note), false));
    }
    let mut view = button(of.view, false);
    view.url = Some(dashboard_link(base_url, record));
    buttons.push(view);
    buttons
}

/// What follows a record's Created message in a workspace: a line, the state it is in, who is on
/// it, and its buttons.
pub(crate) fn blocks(
    workspace: WorkspaceType,
    record: &WorkspaceRecord,
    state: &CardState,
    lines: &CardLines,
    base_url: &str,
) -> Vec<PostBlock> {
    let mut blocks = vec![PostBlock::Divider];
    let name = state.name.as_deref().unwrap_or_default().trim();
    if !name.is_empty() {
        let emoji = state.emoji.as_deref().unwrap_or_default().trim();
        let said = FeedMarkdown::template(&["Current State: **", "**"], &[MarkdownArg::Text(name)]);
        blocks.push(PostBlock::Context(
            format!("{emoji} {}", said.as_str()).trim().to_string(),
        ));
    }
    blocks.extend(lines.lines.iter().cloned().map(PostBlock::Context));
    blocks.push(PostBlock::Buttons(buttons(
        workspace, record, state, base_url,
    )));
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(
        workspace: WorkspaceType,
        kind: WorkspaceEventType,
        state: &CardState,
    ) -> Vec<String> {
        buttons(
            workspace,
            &WorkspaceRecord::new("p", kind, "r"),
            state,
            "https://ou.test",
        )
        .into_iter()
        .map(|button| {
            let primary = if button.is_primary { "*" } else { "" };
            format!("{primary}{}", button.title)
        })
        .collect()
    }

    #[test]
    fn a_card_offers_the_next_step_and_nothing_done_already() {
        let new = CardState::default();
        let under_way = CardState {
            is_under_way: true,
            ..CardState::default()
        };
        let over = CardState {
            is_under_way: true,
            is_over: true,
            ..CardState::default()
        };
        let incident =
            |state: &CardState| titles(WorkspaceType::Slack, WorkspaceEventType::Incident, state);
        assert_eq!(
            incident(&new),
            [
                "*👀 Acknowledge Incident",
                "✅ Resolve Incident",
                "📄 Add Note",
                "🔗 View Incident"
            ]
        );
        assert_eq!(
            incident(&under_way),
            ["*✅ Resolve Incident", "📄 Add Note", "🔗 View Incident"]
        );
        assert_eq!(incident(&over), ["📄 Add Note", "🔗 View Incident"]);
        assert_eq!(
            titles(
                WorkspaceType::MicrosoftTeams,
                WorkspaceEventType::ScheduledMaintenance,
                &under_way
            ),
            ["*✅ Mark as Completed", "🔗 View Event"]
        );
        // Add Note in Microsoft Teams too, whose press opens the note card there.
        assert_eq!(
            titles(
                WorkspaceType::MicrosoftTeams,
                WorkspaceEventType::Incident,
                &new
            ),
            [
                "*👀 Acknowledge Incident",
                "✅ Resolve Incident",
                "📄 Add Note",
                "🔗 View Incident"
            ]
        );
        assert_eq!(
            titles(
                WorkspaceType::MicrosoftTeams,
                WorkspaceEventType::Alert,
                &over
            ),
            ["📄 Add Note", "🔗 View Alert"]
        );
        // Mattermost and Matrix cards keep interactive actions (Mattermost posts signed
        // integration buttons; Matrix renders links and supports Appservice commands).
        assert_eq!(
            titles(
                WorkspaceType::Mattermost,
                WorkspaceEventType::Incident,
                &new
            ),
            [
                "*👀 Acknowledge Incident",
                "✅ Resolve Incident",
                "📄 Add Note",
                "🔗 View Incident"
            ]
        );
        assert_eq!(
            titles(WorkspaceType::Matrix, WorkspaceEventType::Alert, &under_way),
            ["*✅ Resolve Alert", "📄 Add Note", "🔗 View Alert"]
        );
        assert_eq!(
            titles(WorkspaceType::Slack, WorkspaceEventType::Monitor, &new),
            ["🔗 View Monitor"]
        );
    }

    #[test]
    fn a_card_says_the_state_then_who_is_on_the_record() {
        let record = WorkspaceRecord::new("p", WorkspaceEventType::Alert, "r");
        let lines = CardLines {
            lines: vec!["👥 Owners: **Ana**".to_string()],
            facts: Vec::new(),
        };
        let state = CardState {
            name: Some("Acknowledged *now*".to_string()),
            emoji: Some("👀".to_string()),
            ..CardState::default()
        };
        let drawn = blocks(
            WorkspaceType::Slack,
            &record,
            &state,
            &lines,
            "https://ou.test",
        );
        assert_eq!(drawn[0], PostBlock::Divider);
        assert_eq!(
            drawn[1],
            PostBlock::Context("👀 Current State: **Acknowledged \\*now\\***".to_string())
        );
        assert_eq!(
            drawn[2],
            PostBlock::Context("👥 Owners: **Ana**".to_string())
        );
        assert!(matches!(drawn[3], PostBlock::Buttons(_)));
        assert_eq!(drawn.len(), 4);
        let new = blocks(
            WorkspaceType::Slack,
            &record,
            &CardState::default(),
            &CardLines::default(),
            "https://ou.test",
        );
        assert_eq!(new.len(), 2, "a line and the buttons");
    }

    #[test]
    fn a_card_s_state_is_kept_in_node_s_words() {
        let state = CardState {
            name: Some("Ongoing".to_string()),
            emoji: Some("⌛".to_string()),
            is_under_way: true,
            ..CardState::default()
        };
        let kept = state.to_json(WorkspaceEventType::ScheduledMaintenance);
        assert_eq!(
            kept,
            json!({
                "stateName": "Ongoing",
                "stateEmoji": "⌛",
                "isOngoing": true,
                "isEnded": false,
            })
        );
        assert_eq!(CardState::from_json(Some(&kept)), state);
        assert_eq!(
            CardState::from_json(Some(&json!({ "isResolved": true }))),
            CardState {
                is_over: true,
                ..CardState::default()
            }
        );
        assert_eq!(CardState::from_json(None), CardState::default());
    }

    #[test]
    fn a_card_names_the_first_state_only_after_another() {
        let first = CardState {
            name: Some("Identified".to_string()),
            emoji: Some("🔴".to_string()),
            is_first: true,
            ..CardState::default()
        };
        assert_eq!(first.shown(false).name, None);
        assert_eq!(first.shown(true), first, "reopened");
        let later = CardState {
            is_first: false,
            ..first
        };
        assert_eq!(later.shown(false), later);
    }

    #[test]
    fn card_buttons_cover_every_workspace_event_type() {
        let fresh = CardState::default();
        for (kind, expected_view) in [
            (WorkspaceEventType::Alert, "🔗 View Alert"),
            (WorkspaceEventType::IncidentEpisode, "🔗 View Episode"),
            (WorkspaceEventType::AlertEpisode, "🔗 View Episode"),
            (WorkspaceEventType::ScheduledMaintenance, "🔗 View Event"),
            (
                WorkspaceEventType::OnCallDutyPolicy,
                "🔗 View On-Call Policy",
            ),
            (WorkspaceEventType::Monitor, "🔗 View Monitor"),
        ] {
            let btns = titles(WorkspaceType::Slack, kind, &fresh);
            assert!(
                btns.iter().any(|t| t.contains(expected_view)),
                "{kind:?}: {btns:?}"
            );
        }
    }
}
