//! The buttons that move a record on, as every chat has them: Acknowledge, Resolve, Mark as Ongoing
//! and Mark as Completed (Node's `WorkspaceMemberActions`).

use ou_db_pg::list_order::in_list_order;
use ou_db_pg::PgService;
use ou_model_hooks::state_changes::state_tables;
use serde_json::{json, Map};
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

use crate::chat_answers::{Already, ChatAnswer, PressedRecord};
use crate::chat_members::{
    assert_may_create, assert_table_is_on, create_as_member, not_found_refusal, read_as_member,
    ChatMember, ChatRecordKind, ChatRefusal, TRY_AGAIN_MESSAGE,
};
use crate::connect_requests::WorkspacePendingActionKind;
use crate::on_call_answers::OnCallKeypadAnswersRelay;
use crate::record_channels::log::{log_button_press, PressedAt};

/// What a button does to a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordMove {
    kind: ChatRecordKind,
    button: WorkspacePendingActionKind,
    /// The table of the states, the record's state timeline, and there the column of the state.
    states: &'static str,
    timeline: &'static str,
    state_column: &'static str,
}

/// What came of a button pressed on a record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordMoved {
    /// Whether the press moved it; else somebody had done so before.
    pub is_done: bool,
    /// What whoever pressed is told.
    pub answer: ChatAnswer,
}

/// The records that are moved on from a chat.
#[derive(Debug, Clone, Copy)]
pub struct RecordMoves<'a> {
    pub pool: &'a PgPool,
    pub service: &'a PgService,
    /// What answers the pages of whoever acknowledges a record that is acknowledged already.
    pub answers: &'a OnCallKeypadAnswersRelay,
    /// The server's own address, for the links in its answers.
    pub base_url: Option<&'a str>,
}

/// A read that failed: whoever pressed is asked to try again.
fn unreadable(error: &impl std::fmt::Display) -> ChatRefusal {
    tracing::warn!(%error, "Could not read a record whose button was pressed in a chat.");
    ChatRefusal::Unavailable(TRY_AGAIN_MESSAGE.to_owned())
}

impl RecordMove {
    /// The move `button` makes on a record of `kind`, if it is one.
    pub fn new(kind: ChatRecordKind, button: WorkspacePendingActionKind) -> Option<Self> {
        use WorkspacePendingActionKind as Button;
        let is_for_maintenance = match button {
            Button::Acknowledge | Button::Resolve => false,
            Button::MarkAsOngoing | Button::MarkAsComplete => true,
            Button::SavePrivateNote | Button::SavePublicNote | Button::ApprovePublicNote => {
                return None
            }
        };
        if is_for_maintenance != (kind == ChatRecordKind::ScheduledMaintenance) {
            return None;
        }
        let (states, [timeline, _, state_column]) = state_tables(kind.event_type())?;
        Some(Self {
            kind,
            button,
            states,
            timeline,
            state_column,
        })
    }

    /// The move a button's action id asks for, if it is one.
    pub fn of_action(action_id: &str) -> Option<Self> {
        use ChatRecordKind as Kind;
        use WorkspacePendingActionKind as Button;
        let (kind, button) = match action_id {
            "AcknowledgeIncident" => (Kind::Incident, Button::Acknowledge),
            "ResolveIncident" => (Kind::Incident, Button::Resolve),
            "AcknowledgeAlert" | "AckAlert" => (Kind::Alert, Button::Acknowledge),
            "ResolveAlert" => (Kind::Alert, Button::Resolve),
            "AcknowledgeIncidentEpisode" | "AckIncidentEpisode" => {
                (Kind::IncidentEpisode, Button::Acknowledge)
            }
            "ResolveIncidentEpisode" => (Kind::IncidentEpisode, Button::Resolve),
            "AcknowledgeAlertEpisode" | "AckAlertEpisode" => {
                (Kind::AlertEpisode, Button::Acknowledge)
            }
            "ResolveAlertEpisode" => (Kind::AlertEpisode, Button::Resolve),
            "MarkAsOngoing" | "MarkScheduledMaintenanceAsOngoing" => {
                (Kind::ScheduledMaintenance, Button::MarkAsOngoing)
            }
            "MarkAsComplete" | "MarkScheduledMaintenanceAsComplete" => {
                (Kind::ScheduledMaintenance, Button::MarkAsComplete)
            }
            _ => return None,
        };
        Self::new(kind, button)
    }

    /// The kind of record it is made on.
    pub const fn kind(&self) -> ChatRecordKind {
        self.kind
    }

    /// The button that makes it.
    pub(crate) const fn button(&self) -> WorkspacePendingActionKind {
        self.button
    }

    /// What it is, after "You do not have permission to".
    pub fn action(&self) -> String {
        use WorkspacePendingActionKind as Button;
        let noun = self.kind.noun();
        match self.button {
            Button::Acknowledge => format!("acknowledge this {noun}"),
            Button::MarkAsOngoing => format!("mark this {noun} as ongoing"),
            Button::MarkAsComplete => format!("mark this {noun} as complete"),
            _ => format!("resolve this {noun}"),
        }
    }

    /// What Notification Logs call the button.
    fn logged_as(&self) -> String {
        use WorkspacePendingActionKind as Button;
        let record = self.kind.noun().replace(' ', "_");
        match self.button {
            Button::Acknowledge => format!("acknowledge_{record}"),
            Button::MarkAsOngoing => "mark_scheduled_maintenance_as_ongoing".to_owned(),
            Button::MarkAsComplete => "mark_scheduled_maintenance_as_complete".to_owned(),
            _ => format!("resolve_{record}"),
        }
    }

    /// The switch that marks the state it goes to, and what such a state is called.
    const fn goes_to(&self) -> (&'static str, &'static str) {
        use WorkspacePendingActionKind as Button;
        match self.button {
            Button::Acknowledge => ("isAcknowledgedState", "acknowledged"),
            Button::MarkAsOngoing => ("isOngoingState", "ongoing"),
            Button::MarkAsComplete => ("isResolvedState", "completed"),
            _ => ("isResolvedState", "resolved"),
        }
    }
}

impl RecordMoves<'_> {
    /// Moves the record `id` as `mv` asks, as `member`. It writes the row of the state timeline
    /// that the Dashboard writes for the same change, so it is refused where the Dashboard's would
    /// be, and all that follows from it follows. Whoever comes too late is told who was first, but
    /// not while the record's product is off: that is all anybody is told then.
    ///
    /// `pressed_at` is where the button was pressed, for Notification Logs; none for a command.
    pub async fn run(
        &self,
        member: &ChatMember,
        mv: &RecordMove,
        id: Uuid,
        pressed_at: Option<PressedAt<'_>>,
    ) -> Result<RecordMoved, ChatRefusal> {
        let (pool, service, action) = (self.pool, self.service, mv.action());
        assert_table_is_on(service.server_products(), mv.kind.table()).await?;
        read_as_member(service, pool, member, mv.kind, id, &[], &action).await?;
        let state_id = self.state_after(member.project_id, mv, &action).await?;
        let mut row = Map::new();
        row.insert(mv.kind.key().to_owned(), json!(id.to_string()));
        row.insert(mv.state_column.to_owned(), json!(state_id.to_string()));
        // Whoever may not do it is told that, and nothing of who did.
        assert_may_create(service, member, mv.timeline, row.clone(), &action).await?;
        let record = self
            .record(member.project_id, mv.kind, id)
            .await?
            .ok_or_else(|| not_found_refusal(mv.kind, &action))?;
        let already = record.already(pool, service, mv.button).await;
        if let Some(already) = already.map_err(|error| unreadable(&error))? {
            return Ok(self.too_late(member, mv, id, &record, &already).await);
        }
        let created = create_as_member(service, member, mv.timeline, row, Map::new(), &action);
        if let Err(refusal) = created.await {
            // Somebody else may have pressed at the same moment.
            let Ok(Some(record)) = self.record(member.project_id, mv.kind, id).await else {
                return Err(refusal);
            };
            let Ok(Some(already)) = record.already(pool, service, mv.button).await else {
                return Err(refusal);
            };
            return Ok(self.too_late(member, mv, id, &record, &already).await);
        }
        if let Some(pressed_at) = pressed_at {
            let record = Some((mv.kind, id));
            log_button_press(pool, member, pressed_at, &mv.logged_as(), record).await;
        }
        Ok(RecordMoved {
            is_done: true,
            answer: record.done(mv.button),
        })
    }

    /// What a press that comes too late does, and is answered with. Acknowledge says "I'm on it"
    /// all the same: it stops the pages about the record that still go out to whoever pressed.
    async fn too_late(
        &self,
        member: &ChatMember,
        mv: &RecordMove,
        id: Uuid,
        record: &PressedRecord,
        already: &Already,
    ) -> RecordMoved {
        let acknowledges = mv.button == WorkspacePendingActionKind::Acknowledge;
        let answered = match self.answers.get().filter(|_| acknowledges) {
            Some(answers) => answers
                .acknowledge_pressed_late(member, mv.kind, id)
                .await
                .unwrap_or_else(|error| {
                    tracing::error!(%id, %error, "Could not answer the pages of whoever pressed Acknowledge");
                    0
                }),
            None => 0,
        };
        RecordMoved {
            is_done: false,
            answer: if answered > 0 {
                record.page_answered(already)
            } else {
                record.too_late(already)
            },
        }
    }

    async fn record(
        &self,
        project_id: Uuid,
        kind: ChatRecordKind,
        id: Uuid,
    ) -> Result<Option<PressedRecord>, ChatRefusal> {
        PressedRecord::read(self.pool, self.base_url, project_id, kind, id)
            .await
            .map_err(|error| unreadable(&error))
    }

    /// The state a record is in after `mv`: the project's first one with its switch.
    async fn state_after(
        &self,
        project_id: Uuid,
        mv: &RecordMove,
        action: &str,
    ) -> Result<Uuid, ChatRefusal> {
        let (switch, called) = mv.goes_to();
        let state_id: Option<Uuid> = sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT "_id" FROM "{}"
               WHERE "projectId" = $1 AND "{switch}" AND "deletedAt" IS NULL
               ORDER BY {} LIMIT 1"#,
            mv.states,
            in_list_order(mv.states)
        )))
        .bind(project_id)
        .fetch_optional(self.pool)
        .await
        .map_err(|error| unreadable(&error))?;
        state_id.ok_or_else(|| {
            ChatRefusal::Said(format!(
                "Could not {action}: this project has no {called} state for it. Add one in the project's settings, then try again."
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_record_button_moves_its_own_kind_of_record() {
        let cases = [
            (
                "AcknowledgeIncident",
                ChatRecordKind::Incident,
                "IncidentStateTimeline",
            ),
            (
                "ResolveIncident",
                ChatRecordKind::Incident,
                "IncidentStateTimeline",
            ),
            (
                "AcknowledgeAlert",
                ChatRecordKind::Alert,
                "AlertStateTimeline",
            ),
            ("ResolveAlert", ChatRecordKind::Alert, "AlertStateTimeline"),
            (
                "AcknowledgeIncidentEpisode",
                ChatRecordKind::IncidentEpisode,
                "IncidentEpisodeStateTimeline",
            ),
            (
                "ResolveIncidentEpisode",
                ChatRecordKind::IncidentEpisode,
                "IncidentEpisodeStateTimeline",
            ),
            (
                "AcknowledgeAlertEpisode",
                ChatRecordKind::AlertEpisode,
                "AlertEpisodeStateTimeline",
            ),
            (
                "ResolveAlertEpisode",
                ChatRecordKind::AlertEpisode,
                "AlertEpisodeStateTimeline",
            ),
            (
                "MarkAsOngoing",
                ChatRecordKind::ScheduledMaintenance,
                "ScheduledMaintenanceStateTimeline",
            ),
            (
                "MarkAsComplete",
                ChatRecordKind::ScheduledMaintenance,
                "ScheduledMaintenanceStateTimeline",
            ),
        ];
        for (action_id, kind, timeline) in cases {
            let mv = RecordMove::of_action(action_id);
            assert!(
                mv.is_some_and(|mv| mv.kind == kind && mv.timeline == timeline),
                "{action_id} moves a {} through {timeline}",
                kind.noun()
            );
        }
        assert!(RecordMove::of_action("ApproveSecurityPlaybookStep").is_none());
        assert!(RecordMove::of_action("ShowOnCall").is_none());
    }

    #[test]
    fn each_button_says_what_it_does() {
        let of = |action_id: &str| {
            let mv = RecordMove::of_action(action_id)?;
            let (switch, _) = mv.goes_to();
            Some((mv.kind(), switch, mv.action(), mv.logged_as()))
        };
        use ChatRecordKind as Kind;
        for (action_id, kind, switch, action, logged_as) in [
            (
                "AcknowledgeIncident",
                Kind::Incident,
                "isAcknowledgedState",
                "acknowledge this incident",
                "acknowledge_incident",
            ),
            (
                "ResolveIncident",
                Kind::Incident,
                "isResolvedState",
                "resolve this incident",
                "resolve_incident",
            ),
            (
                "AcknowledgeAlertEpisode",
                Kind::AlertEpisode,
                "isAcknowledgedState",
                "acknowledge this alert episode",
                "acknowledge_alert_episode",
            ),
            (
                "MarkAsOngoing",
                Kind::ScheduledMaintenance,
                "isOngoingState",
                "mark this scheduled maintenance event as ongoing",
                "mark_scheduled_maintenance_as_ongoing",
            ),
            (
                "MarkScheduledMaintenanceAsComplete",
                Kind::ScheduledMaintenance,
                "isResolvedState",
                "mark this scheduled maintenance event as complete",
                "mark_scheduled_maintenance_as_complete",
            ),
        ] {
            let expected = (kind, switch, action.to_owned(), logged_as.to_owned());
            assert_eq!(of(action_id), Some(expected));
        }
        for no_move in ["ViewIncident", "AddIncidentNote", "ShowOnCall", ""] {
            assert_eq!(of(no_move), None, "{no_move}");
        }
    }

    #[test]
    fn a_button_is_made_for_its_own_kind_of_record() {
        use WorkspacePendingActionKind as Button;
        for (kind, button) in [
            (ChatRecordKind::Incident, Button::MarkAsComplete),
            (ChatRecordKind::ScheduledMaintenance, Button::Acknowledge),
            (ChatRecordKind::SecurityCase, Button::Resolve),
            (ChatRecordKind::Alert, Button::SavePrivateNote),
        ] {
            assert_eq!(RecordMove::new(kind, button), None, "{kind:?} {button:?}");
        }
    }
}
