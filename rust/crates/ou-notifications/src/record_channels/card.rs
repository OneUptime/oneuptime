//! What follows a record's Created message in its channels: who is on it, the state it is in, its
//! buttons, and a menu of what fewer people need (Node's
//! `*WorkspaceMessages.get*CreateMessageBlocks` and `WorkspaceRecordAnnouncementCard`).
//!
//! What a button or an entry does is in `chat_record_moves` and `chat_record_forms`.

use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord, WorkspaceType};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool, Row};
use uuid::Uuid;

use super::card_lines::CardLines;
use super::record::{dashboard_link, state_columns};
use crate::chat_pages::VIEW_PAGE_ABOUT_INCIDENT;
use crate::mattermost_record_forms::MattermostForm;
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
            add_note: Some("ViewAddIncidentNote"),
            view: ("🔗 View Incident", "ViewIncident"),
        },
        WorkspaceEventType::Alert => Buttons {
            start: Some(("👀 Acknowledge Alert", "AcknowledgeAlert")),
            finish: Some(("✅ Resolve Alert", "ResolveAlert")),
            add_note: Some("ViewAddAlertNote"),
            view: ("🔗 View Alert", "ViewAlert"),
        },
        WorkspaceEventType::IncidentEpisode => Buttons {
            start: Some(("👀 Acknowledge Episode", "AcknowledgeIncidentEpisode")),
            finish: Some(("✅ Resolve Episode", "ResolveIncidentEpisode")),
            add_note: Some("ViewAddIncidentEpisodeNote"),
            view: ("🔗 View Episode", "ViewIncidentEpisode"),
        },
        WorkspaceEventType::AlertEpisode => Buttons {
            start: Some(("👀 Acknowledge Episode", "AcknowledgeAlertEpisode")),
            finish: Some(("✅ Resolve Episode", "ResolveAlertEpisode")),
            add_note: Some("ViewAddAlertEpisodeNote"),
            view: ("🔗 View Episode", "ViewAlertEpisode"),
        },
        WorkspaceEventType::ScheduledMaintenance => Buttons {
            start: Some(("⌛ Mark as Ongoing", "MarkScheduledMaintenanceAsOngoing")),
            finish: Some(("✅ Mark as Completed", "MarkScheduledMaintenanceAsComplete")),
            // It is in the menu.
            add_note: None,
            view: ("🔗 View Event", "ViewScheduledMaintenance"),
        },
        WorkspaceEventType::OnCallDutyPolicy => {
            view_only(("🔗 View On-Call Policy", "ViewOnCallPolicy"))
        }
        _ => view_only(("🔗 View Monitor", "ViewMonitor")),
    }
}

/// The menu of a kind of record's card: how each entry is titled, and what choosing it asks for.
const fn menu_of(event_type: WorkspaceEventType) -> &'static [(&'static str, &'static str)] {
    match event_type {
        WorkspaceEventType::Incident => &[
            ("⚠️ Change Severity", "ViewChangeIncidentSeverity"),
            ("➡️ Change Incident State", "ViewChangeIncidentState"),
            ("👤 Assign Role", "ViewAssignIncidentRole"),
            ("📟 Page Someone", VIEW_PAGE_ABOUT_INCIDENT),
            ("📝 Edit Custom Fields", "ViewEditIncidentCustomFields"),
        ],
        WorkspaceEventType::Alert => &[
            ("📞 Execute On-Call Policy", "ViewExecuteAlertOnCallPolicy"),
            ("➡️ Change Alert State", "ViewChangeAlertState"),
        ],
        WorkspaceEventType::IncidentEpisode => &[
            (
                "📞 Execute On-Call Policy",
                "ViewExecuteIncidentEpisodeOnCallPolicy",
            ),
            ("➡️ Change Episode State", "ViewChangeIncidentEpisodeState"),
        ],
        WorkspaceEventType::AlertEpisode => &[
            (
                "📞 Execute On-Call Policy",
                "ViewExecuteAlertEpisodeOnCallPolicy",
            ),
            ("➡️ Change Episode State", "ViewChangeAlertEpisodeState"),
        ],
        WorkspaceEventType::ScheduledMaintenance => &[
            ("📄 Add Note", "ViewAddScheduledMaintenanceNote"),
            ("➡️ Change State", "ViewChangeScheduledMaintenanceState"),
        ],
        _ => &[],
    }
}

/// What a record's menu offers in a workspace: in Mattermost, no form that its dialogs have no
/// fields for.
fn menu(workspace: WorkspaceType, record: &WorkspaceRecord) -> Vec<PostButton> {
    let is_drawn = |action_id: &str| {
        workspace != WorkspaceType::Mattermost || MattermostForm::opened_by(action_id).is_some()
    };
    menu_of(record.event_type)
        .iter()
        .filter(|(_, action_id)| is_drawn(action_id))
        .map(|(title, action_id)| PostButton {
            title: (*title).to_string(),
            action_id: (*action_id).to_string(),
            value: record.id.clone(),
            url: None,
            is_primary: false,
        })
        .collect()
}

/// A record's buttons: what moves it on first, as the next thing to press, nothing that is done
/// already, and the link to its page where the server knows its own address.
fn buttons(record: &WorkspaceRecord, state: &CardState, base_url: Option<&str>) -> Vec<PostButton> {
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
    if let Some(base_url) = base_url {
        let mut view = button(of.view, false);
        view.url = Some(dashboard_link(base_url, record));
        buttons.push(view);
    }
    buttons
}

/// What somebody can do from a message about a record: its buttons, and its menu after them.
pub(crate) fn actions(
    workspace: WorkspaceType,
    record: &WorkspaceRecord,
    state: &CardState,
    base_url: Option<&str>,
) -> Vec<PostBlock> {
    let mut blocks = vec![PostBlock::Buttons(buttons(record, state, base_url))];
    let menu = menu(workspace, record);
    if !menu.is_empty() {
        blocks.push(PostBlock::Menu(menu));
    }
    blocks
}

/// What follows a record's Created message in a workspace: a line, the state it is in, who is on
/// it, its buttons and its menu.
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
    blocks.extend(actions(workspace, record, state, Some(base_url)));
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat_answers::pressed_button;
    use crate::connect_requests::WorkspaceConnectRequestAgainKind as Again;

    /// What is under a message in a chat: "*" marks the next step, "⋯" what is in the menu.
    fn drawn(workspace: WorkspaceType, kind: WorkspaceEventType, state: &CardState) -> Vec<String> {
        let record = WorkspaceRecord::new("p", kind, "r");
        let drawn = actions(workspace, &record, state, Some("https://ou.test"));
        let mut titles = Vec::new();
        for block in drawn {
            let (buttons, mark) = match block {
                PostBlock::Buttons(buttons) => (buttons, ""),
                PostBlock::Menu(entries) => (entries, "⋯"),
                _ => continue,
            };
            for button in buttons {
                assert_eq!(button.value, "r", "{}", button.title);
                let mark = if button.is_primary { "*" } else { mark };
                titles.push(format!("{mark}{}", button.title));
            }
        }
        titles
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
        let menu = ["⋯📞 Execute On-Call Policy", "⋯➡️ Change Alert State"];
        for (state, buttons) in [
            (
                &new,
                &[
                    "*👀 Acknowledge Alert",
                    "✅ Resolve Alert",
                    "📄 Add Note",
                    "🔗 View Alert",
                ][..],
            ),
            (
                &under_way,
                &["*✅ Resolve Alert", "📄 Add Note", "🔗 View Alert"],
            ),
            (&over, &["📄 Add Note", "🔗 View Alert"]),
        ] {
            let shown = drawn(WorkspaceType::Slack, WorkspaceEventType::Alert, state);
            assert_eq!(shown, [buttons, &menu].concat());
        }
        // A server that does not know its own address has no page to open.
        let record = WorkspaceRecord::new("p", WorkspaceEventType::Alert, "r");
        let without_a_page = actions(WorkspaceType::Slack, &record, &over, None);
        assert!(matches!(
            &without_a_page[0],
            PostBlock::Buttons(buttons) if buttons.len() == 1 && buttons[0].title == "📄 Add Note"
        ));
    }

    #[test]
    fn every_kind_of_card_has_node_s_buttons_and_menu() {
        let new = CardState::default();
        let under = |workspace, kind| drawn(workspace, kind, &new);
        let incident = [
            "*👀 Acknowledge Incident",
            "✅ Resolve Incident",
            "📄 Add Note",
            "🔗 View Incident",
            "⋯⚠️ Change Severity",
            "⋯➡️ Change Incident State",
            "⋯👤 Assign Role",
            "⋯📟 Page Someone",
            "⋯📝 Edit Custom Fields",
        ];
        let episode = [
            "*👀 Acknowledge Episode",
            "✅ Resolve Episode",
            "📄 Add Note",
            "🔗 View Episode",
            "⋯📞 Execute On-Call Policy",
            "⋯➡️ Change Episode State",
        ];
        let maintenance = [
            "*⌛ Mark as Ongoing",
            "✅ Mark as Completed",
            "🔗 View Event",
            "⋯📄 Add Note",
            "⋯➡️ Change State",
        ];
        use WorkspaceEventType as Kind;
        for chat in [
            WorkspaceType::Slack,
            WorkspaceType::MicrosoftTeams,
            WorkspaceType::Mattermost,
        ] {
            // A dialog of Mattermost has no fields for the last three.
            let shown = match chat {
                WorkspaceType::Mattermost => &incident[..6],
                _ => &incident[..],
            };
            assert_eq!(under(chat, Kind::Incident), shown);
            assert_eq!(under(chat, Kind::IncidentEpisode), episode);
            assert_eq!(under(chat, Kind::AlertEpisode), episode);
            assert_eq!(under(chat, Kind::ScheduledMaintenance), maintenance);
            assert_eq!(under(chat, Kind::Monitor), ["🔗 View Monitor"]);
            assert_eq!(
                under(chat, Kind::OnCallDutyPolicy),
                ["🔗 View On-Call Policy"]
            );
        }
    }

    /// Whoever has to connect their account first is told what to press again, as the card has it.
    #[test]
    fn a_form_is_called_as_the_card_calls_what_opens_it() {
        for kind in [
            WorkspaceEventType::Incident,
            WorkspaceEventType::Alert,
            WorkspaceEventType::IncidentEpisode,
            WorkspaceEventType::AlertEpisode,
            WorkspaceEventType::ScheduledMaintenance,
        ] {
            let add_note = buttons_of(kind).add_note.map(|id| ("📄 Add Note", id));
            let buttons = add_note.into_iter().map(|button| (button, Again::Button));
            let menu = menu_of(kind).iter().map(|entry| (*entry, Again::MenuItem));
            for ((title, action_id), found_in) in buttons.chain(menu) {
                let again = pressed_button(action_id, "", None, "OneUptime").again;
                let again = again.map(|again| (again.kind, again.label.unwrap_or_default()));
                let (_, title) = title.split_once(' ').unwrap_or_default();
                assert_eq!(again, Some((found_in, title.to_string())), "{action_id}");
            }
        }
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
        assert!(matches!(drawn[4], PostBlock::Menu(_)));
        assert_eq!(drawn.len(), 5);
        let new = blocks(
            WorkspaceType::Slack,
            &record,
            &CardState::default(),
            &CardLines::default(),
            "https://ou.test",
        );
        assert_eq!(new.len(), 3, "a line, the buttons and the menu");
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
}
