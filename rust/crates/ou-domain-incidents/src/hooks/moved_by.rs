//! Who moved a record into a state, as the line of its timeline names them.
//!
//! OneUptime moves some records because another one moved: the members of an episode, the alerts
//! linked to an incident, an episode whose records are all acknowledged. Such a line names whoever
//! moved that other one (#21627). They did both with it, and who looks for the person that has an
//! alert finds them, and not OneUptime. The line's cause says how it came about.
//!
//! They did not act on this record itself, though: none of their own pages about it is answered
//! with it ([`changed_by`]).

use super::state_steps::StateSteps;
use super::{id_of, is_set};
use ou_db_pg::{CreateBy, InteractionProps, PgRow, RecordActorType};
use serde_json::{json, Value};
use uuid::Uuid;

/// What the create of a line says when it moves its record along with another
/// (`miscDataProps`).
const IS_MOVED_ALONG_KEY: &str = "isMovedAlong";

/// A person, or an API key, a workflow or an MCP client. OneUptime itself, unless it says more.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct MovedBy {
    pub(super) user_id: Option<Uuid>,
    actor_type: Option<String>,
    pub(super) actor_id: Option<Uuid>,
}

impl MovedBy {
    /// Whoever wrote `line`.
    pub(super) fn of_line(line: &PgRow) -> Self {
        let id = |column: &str| Uuid::parse_str(&id_of(line, column)).ok();
        let actor_type = line.get("createdByActorType").and_then(Value::as_str);
        Self {
            user_id: id("createdByUserId"),
            actor_type: actor_type.map(str::to_string),
            actor_id: id("createdByActorId"),
        }
    }

    /// Whoever writes with `props`.
    pub(super) fn from_props(props: &InteractionProps) -> Self {
        let id = |id: Option<String>| Uuid::parse_str(&id?).ok();
        props
            .record_actor()
            .map_or_else(Self::default, |actor| Self {
                user_id: id(actor.user_id),
                actor_type: Some(actor.kind.as_str().to_string()),
                actor_id: id(actor.actor_id),
            })
    }

    /// The person `user_id`, when there is one, or whatever else acted as `actor_type` says.
    pub(crate) fn named(user_id: Option<Uuid>, actor_type: Option<String>) -> Self {
        Self {
            user_id,
            actor_type,
            actor_id: None,
        }
    }

    /// What kind of caller it was, as a record says it.
    pub(super) fn actor_type(&self) -> &str {
        let person = self.user_id.map(|_| RecordActorType::User);
        let unsaid = person.unwrap_or(RecordActorType::System).as_str();
        self.actor_type.as_deref().unwrap_or(unsaid)
    }

    /// Has `line`, which OneUptime writes, name them.
    pub(super) fn name_on(&self, line: &mut PgRow) {
        for (column, value) in [
            ("createdByUserId", json!(self.user_id)),
            ("createdByActorType", json!(self.actor_type())),
            ("createdByActorId", json!(self.actor_id)),
        ] {
            line.insert(column.to_string(), value);
        }
    }

    /// The create of `line`, by OneUptime, that moves its record along with one they moved.
    pub(crate) fn line_along(&self, mut line: PgRow) -> CreateBy {
        self.name_on(&mut line);
        let mut create = CreateBy::new(line, InteractionProps::root());
        let misc = &mut create.misc_data_props;
        misc.insert(IS_MOVED_ALONG_KEY.to_string(), json!(true));
        create
    }
}

/// Which member moved a record to the state of `line`, by acting on this record: whoever the line
/// names, else whoever asked for its create. None for an API key, a workflow and OneUptime itself,
/// nor for a record that moved along with another.
pub(super) fn changed_by(line: &PgRow, create_by: &CreateBy, steps: &StateSteps) -> Option<Uuid> {
    let props = &create_by.props;
    let is_moved_along =
        props.is_root && create_by.misc_data_props.get(IS_MOVED_ALONG_KEY) == Some(&json!(true));
    if is_moved_along || steps.are_along() {
        return None;
    }
    let user_id = if is_set(line, "createdByUserId") {
        id_of(line, "createdByUserId")
    } else {
        props.user_id.clone()?
    };
    Uuid::parse_str(&user_id).ok()
}
