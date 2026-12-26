//! How a level of a policy comes to somebody, and why a target of it reaches nobody
//! (`OnCallTestPageReachedThrough`, `OnCallTestPageNotPaged`): each with the names and the date it
//! names, as a code a reader's page words in their language and as its English sentence.

use super::model::NotPagedCode;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_i18n::node_dates::friendly_server_date;
use serde_json::{json, Map, Value};

/// Why a page reaches somebody the level does not name themselves
/// (`OnCallTestPageReachedThrough`), with the name that says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReachedThrough {
    /// A member of a team the level names.
    Team(String),
    /// Who is on call in a schedule the level names.
    Schedule(String),
    /// Who is next in the rotation of a schedule the level names.
    ScheduleNextInRotation(String),
    /// Who covers for somebody who is away.
    CoveringFor(String),
}

impl ReachedThrough {
    fn code_and_name(&self) -> (&'static str, &str) {
        match self {
            Self::Team(name) => ("Team", name),
            Self::Schedule(name) => ("Schedule", name),
            Self::ScheduleNextInRotation(name) => ("ScheduleNextInRotation", name),
            Self::CoveringFor(name) => ("CoveringFor", name),
        }
    }

    /// Itself when there is a name to say it with (`reachedThroughOf`).
    pub fn if_named(self) -> Option<Self> {
        (!self.code_and_name().1.is_empty()).then_some(self)
    }

    /// In English: "Team Platform" (`getReachedThroughText`).
    pub fn text(&self) -> String {
        match self {
            Self::Team(name) => format!("Team {name}"),
            Self::Schedule(name) => format!("Schedule {name}"),
            Self::ScheduleNextInRotation(name) => format!("Schedule {name} (next in rotation)"),
            Self::CoveringFor(name) => format!("Covering for {name}"),
        }
    }

    /// The code with its name, as a page reads it (`reachedThroughCode`).
    pub fn to_json(&self) -> Value {
        let (code, name) = self.code_and_name();
        json!({ "code": code, "name": name })
    }
}

/// Why a target of a level reaches nobody (`OnCallTestPageNotPaged`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotPaged {
    /// The policy has no escalation levels.
    PolicyHasNoLevels,
    /// The level at this place names no team, person or schedule.
    LevelNamesNobody(i64),
    /// This team has no members.
    TeamHasNoMembers(String),
    /// This schedule, which the level pages by rotation, has nobody next.
    NobodyNextInRotation(String),
    /// This schedule has nobody on call now.
    NobodyOnCall(String),
    /// This schedule is in its off hours until its hours begin: nobody is meant to be on call.
    OffHours(String, DateTime<Utc>),
    /// This person is away until then, and nobody covers for them.
    AwayWithNobodyCovering(String, DateTime<Utc>),
    /// This person is not a member of the project.
    NotProjectMember(String),
}

/// A person whose name is not known, in a sentence.
fn someone(name: &str) -> &str {
    if name.is_empty() {
        "Someone"
    } else {
        name
    }
}

/// A moment as JavaScript's `toISOString` writes it.
fn iso(at: DateTime<Utc>) -> Value {
    json!(at.to_rfc3339_opts(SecondsFormat::Millis, true))
}

impl NotPaged {
    /// Why, without what it names.
    pub fn code(&self) -> NotPagedCode {
        match self {
            Self::PolicyHasNoLevels => NotPagedCode::PolicyHasNoLevels,
            Self::LevelNamesNobody(_) => NotPagedCode::LevelNamesNobody,
            Self::TeamHasNoMembers(_) => NotPagedCode::TeamHasNoMembers,
            Self::NobodyNextInRotation(_) => NotPagedCode::NobodyNextInRotation,
            Self::NobodyOnCall(_) => NotPagedCode::NobodyOnCall,
            Self::OffHours(..) => NotPagedCode::OffHours,
            Self::AwayWithNobodyCovering(..) => NotPagedCode::AwayWithNobodyCovering,
            Self::NotProjectMember(_) => NotPagedCode::NotProjectMember,
        }
    }

    /// In English, naming what to put right (`getNotPagedMessage`).
    pub fn message(&self) -> String {
        match self {
            Self::PolicyHasNoLevels => {
                "This policy has no escalation rules yet, so a test pages nobody.".to_string()
            }
            Self::LevelNamesNobody(order) if *order > 1 => format!(
                "Escalation rule {order} pages nobody yet. Add people, a team or a schedule to it."
            ),
            Self::LevelNamesNobody(_) => "The first escalation rule pages nobody yet. Add people, a team or a schedule to it.".to_string(),
            Self::TeamHasNoMembers(team) => format!("Team {team} has no members."),
            Self::NobodyNextInRotation(schedule) => {
                format!("Nobody is next in the rotation of schedule {schedule}.")
            }
            Self::NobodyOnCall(schedule) => {
                format!("Nobody is on call in schedule {schedule} now.")
            }
            Self::OffHours(schedule, begins_at) => format!(
                "Schedule {schedule} is off hours until {}: nobody is meant to be on call in it now.",
                friendly_server_date(*begins_at, "en")
            ),
            Self::AwayWithNobodyCovering(name, until) => format!(
                "{} is away until {}, with nobody covering.",
                someone(name),
                friendly_server_date(*until, "en")
            ),
            Self::NotProjectMember(name) => {
                format!("{} is not a member of this project.", someone(name))
            }
        }
    }

    /// The code with what it names and its sentence, as a page reads it (`notPagedCodes`).
    pub fn to_json(&self) -> Value {
        let mut written = Map::new();
        written.insert("code".to_string(), json!(self.code().as_str()));
        let mut name = |key: &str, value: Value| {
            written.insert(key.to_string(), value);
        };
        match self {
            Self::PolicyHasNoLevels => {}
            Self::LevelNamesNobody(order) => name("levelOrder", json!(order)),
            Self::TeamHasNoMembers(team) => name("teamName", json!(team)),
            Self::NobodyNextInRotation(schedule) | Self::NobodyOnCall(schedule) => {
                name("scheduleName", json!(schedule));
            }
            Self::OffHours(schedule, begins_at) => {
                name("scheduleName", json!(schedule));
                name("onCallHoursBeginAt", iso(*begins_at));
            }
            Self::AwayWithNobodyCovering(person, until) => {
                name("userName", json!(someone(person)));
                name("awayUntil", iso(*until));
            }
            Self::NotProjectMember(person) => name("userName", json!(someone(person))),
        }
        written.insert("message".to_string(), json!(self.message()));
        Value::Object(written)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_person_is_reached_through_what_the_level_names_when_it_has_a_name() {
        for (through, text, code) in [
            (
                ReachedThrough::Team("Ops".to_string()),
                "Team Ops",
                json!({ "code": "Team", "name": "Ops" }),
            ),
            (
                ReachedThrough::Schedule("Weekdays".to_string()),
                "Schedule Weekdays",
                json!({ "code": "Schedule", "name": "Weekdays" }),
            ),
            (
                ReachedThrough::ScheduleNextInRotation("Weekdays".to_string()),
                "Schedule Weekdays (next in rotation)",
                json!({ "code": "ScheduleNextInRotation", "name": "Weekdays" }),
            ),
            (
                ReachedThrough::CoveringFor("Ana".to_string()),
                "Covering for Ana",
                json!({ "code": "CoveringFor", "name": "Ana" }),
            ),
        ] {
            assert_eq!(through.text(), text);
            assert_eq!(through.to_json(), code);
            assert!(through.if_named().is_some());
        }
        assert_eq!(ReachedThrough::Team(String::new()).if_named(), None);
    }

    #[test]
    fn a_target_that_reaches_nobody_is_named_with_when_that_ends() {
        let until = DateTime::parse_from_rfc3339("2026-12-28T08:00:00Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default();
        for (reason, expected) in [
            (
                NotPaged::PolicyHasNoLevels,
                json!({ "code": "PolicyHasNoLevels", "message": "This policy has no escalation rules yet, so a test pages nobody." }),
            ),
            (
                NotPaged::LevelNamesNobody(1),
                json!({ "code": "LevelNamesNobody", "levelOrder": 1, "message": "The first escalation rule pages nobody yet. Add people, a team or a schedule to it." }),
            ),
            (
                NotPaged::LevelNamesNobody(3),
                json!({ "code": "LevelNamesNobody", "levelOrder": 3, "message": "Escalation rule 3 pages nobody yet. Add people, a team or a schedule to it." }),
            ),
            (
                NotPaged::TeamHasNoMembers("Ops".to_string()),
                json!({ "code": "TeamHasNoMembers", "teamName": "Ops", "message": "Team Ops has no members." }),
            ),
            (
                NotPaged::NobodyNextInRotation("Nights".to_string()),
                json!({ "code": "NobodyNextInRotation", "scheduleName": "Nights", "message": "Nobody is next in the rotation of schedule Nights." }),
            ),
            (
                NotPaged::NobodyOnCall("Nights".to_string()),
                json!({ "code": "NobodyOnCall", "scheduleName": "Nights", "message": "Nobody is on call in schedule Nights now." }),
            ),
            (
                NotPaged::OffHours("Office".to_string(), until),
                json!({ "code": "OffHours", "scheduleName": "Office", "onCallHoursBeginAt": "2026-12-28T08:00:00.000Z", "message": "Schedule Office is off hours until Dec 28, 2026, 8:00 AM UTC: nobody is meant to be on call in it now." }),
            ),
            (
                NotPaged::AwayWithNobodyCovering("Ana".to_string(), until),
                json!({ "code": "AwayWithNobodyCovering", "userName": "Ana", "awayUntil": "2026-12-28T08:00:00.000Z", "message": "Ana is away until Dec 28, 2026, 8:00 AM UTC, with nobody covering." }),
            ),
            (
                NotPaged::NotProjectMember(String::new()),
                json!({ "code": "NotProjectMember", "userName": "Someone", "message": "Someone is not a member of this project." }),
            ),
        ] {
            assert_eq!(reason.to_json(), expected);
        }
    }
}
