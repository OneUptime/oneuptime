//! What the Page someone form offers: the project's on-call schedules, people, teams and on-call
//! policies, as the member reads them.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::{ChatPages, MAX_ROWS};
use crate::chat_members::{ChatRefusal, TRY_AGAIN_MESSAGE};
use crate::chat_reader::{id_of, text_of, Row};
use crate::chat_shared_names::{
    details, has_twins, label, Reader, DESCRIPTION_LENGTH, SCHEDULE_DESCRIPTION_LENGTH,
};

/// How many of each kind the form offers: Slack shows 100 options in a group.
const MAX_CHOICES: usize = 100;

/// The kinds of the form's choices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChoiceKind {
    Schedule,
    Person,
    Team,
    Policy,
}

impl ChoiceKind {
    /// What a choice's value starts with.
    pub(super) const fn word(self) -> &'static str {
        match self {
            Self::Schedule => "schedule",
            Self::Person => "user",
            Self::Team => "team",
            Self::Policy => "policy",
        }
    }

    /// Its word in the middle of a sentence.
    pub(super) const fn noun(self) -> &'static str {
        match self {
            Self::Schedule => "on-call schedule",
            Self::Person => "person",
            Self::Team => "team",
            Self::Policy => "on-call policy",
        }
    }

    /// What its choices stand under.
    const fn heading(self) -> &'static str {
        match self {
            Self::Schedule => "On-call schedules",
            Self::Person => "People",
            Self::Team => "Teams",
            Self::Policy => "On-call policies",
        }
    }

    /// A choice's value: "schedule:<id>".
    pub(super) fn value(self, id: Uuid) -> String {
        format!("{}:{id}", self.word())
    }
}

/// One choice of the form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Choice {
    pub(crate) value: String,
    /// The name of who or what it is.
    pub(crate) name: String,
    /// What the list shows: the name, with who is on call and what sets it apart.
    pub(crate) label: String,
}

/// The choices of one kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChoiceGroup {
    pub(crate) kind: ChoiceKind,
    pub(crate) label: &'static str,
    pub(crate) choices: Vec<Choice>,
    /// How many more there are than the form offers.
    pub(crate) not_shown: usize,
}

impl ChatPages<'_> {
    /// What the form offers, each kind by name. A kind the member may not read, or of which
    /// there is nothing, is left out.
    pub(crate) async fn choices(&self) -> Result<Vec<ChoiceGroup>, ChatRefusal> {
        let person = json!({ "_id": true, "name": true, "email": true });
        // A description and a day tell two of one name apart.
        let named = json!({ "_id": true, "name": true, "description": true, "createdAt": true });
        let limit = u32::try_from(MAX_CHOICES).unwrap_or(u32::MAX);
        let query = |column: &str, value: bool| Map::from_iter([(column.to_owned(), json!(value))]);
        let ((schedules, on_call), members, teams, policies) = tokio::try_join!(
            async {
                let table = "OnCallDutyPolicySchedule";
                let schedules = self.rows(table, Map::new(), &named, limit).await?;
                let on_call = self.on_call_now(&schedules).await?;
                Ok::<_, ChatRefusal>((schedules, on_call))
            },
            async {
                let select = json!({ "_id": true, "userId": true, "user": person });
                let accepted = query("hasAcceptedInvitation", true);
                self.rows("TeamMember", accepted, &select, MAX_ROWS).await
            },
            self.rows("Team", Map::new(), &named, limit),
            // An archived policy pages no one.
            self.rows(
                "OnCallDutyPolicy",
                query("isArchived", false),
                &named,
                limit
            ),
        )?;
        let reader = if [&schedules, &teams, &policies]
            .into_iter()
            .any(|rows| has_twins(rows))
        {
            Reader::read(self.reader.pool, self.reader.member.user_id).await
        } else {
            Reader::default()
        };
        let groups = [
            schedule_choices(&schedules, &on_call, &reader),
            person_choices(&members, self.reader.member.user_id),
            named_choices(ChoiceKind::Team, &teams, "Unnamed team", &reader),
            named_choices(ChoiceKind::Policy, &policies, "Unnamed policy", &reader),
        ];
        Ok(groups
            .into_iter()
            .filter(|group| !group.choices.is_empty())
            .collect())
    }

    /// Who a page to each of `schedules` goes to now, by name. The page works it out, not the
    /// schedule's roster: that is as old as the last hand-off, and follows an override of the one
    /// policy that pages the schedule, which a page from a chat does not.
    async fn on_call_now(&self, schedules: &[Row]) -> Result<HashMap<Uuid, String>, ChatRefusal> {
        let ids: Vec<Uuid> = schedules.iter().filter_map(id_of).collect();
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let not_known = || ChatRefusal::Unavailable(TRY_AGAIN_MESSAGE.to_owned());
        let pages = self.on_call.get().ok_or_else(not_known)?;
        pages
            .on_call_now(self.reader.member.project_id, &ids)
            .await
            .map_err(|_| not_known())
    }
}

fn group(kind: ChoiceKind, mut choices: Vec<Choice>) -> ChoiceGroup {
    let not_shown = choices.len().saturating_sub(MAX_CHOICES);
    choices.truncate(MAX_CHOICES);
    ChoiceGroup {
        kind,
        label: kind.heading(),
        choices,
        not_shown,
    }
}

/// "Primary (Ada Lovelace on call now)": a schedule pages whoever is on call in it when the page
/// goes out. `on_call` names them by schedule.
fn schedule_choices(rows: &[Row], on_call: &HashMap<Uuid, String>, reader: &Reader) -> ChoiceGroup {
    let twins = details(rows, reader, SCHEDULE_DESCRIPTION_LENGTH);
    let choices = rows.iter().filter_map(|row| {
        let id = id_of(row)?;
        let name = text_of(row, "name").unwrap_or("Unnamed schedule");
        let on_call = on_call.get(&id).map_or("nobody", String::as_str);
        let twin = twins.get(&id).map(String::as_str).unwrap_or_default();
        Some(Choice {
            value: ChoiceKind::Schedule.value(id),
            name: name.to_owned(),
            label: label(name, &format!("{twin} ({on_call} on call now)")),
        })
    });
    group(ChoiceKind::Schedule, choices.collect())
}

/// The members of the project's teams, each once, by name, with the member themselves marked.
fn person_choices(rows: &[Row], member: Uuid) -> ChoiceGroup {
    let mut seen: HashSet<Uuid> = HashSet::new();
    let mut choices: Vec<Choice> = rows
        .iter()
        .filter_map(|row| {
            let user = row.get("user").and_then(Value::as_object);
            let id = text_of(row, "userId")
                .and_then(|id| Uuid::try_parse(id).ok())
                .or_else(|| id_of(user?))
                .filter(|id| seen.insert(*id))?;
            let name = user.and_then(name_of_person).unwrap_or("Someone");
            Some(Choice {
                value: ChoiceKind::Person.value(id),
                name: name.to_owned(),
                label: label(name, if id == member { " (you)" } else { "" }),
            })
        })
        .collect();
    choices.sort_by_cached_key(|choice| (choice.name.to_lowercase(), choice.name.clone()));
    group(ChoiceKind::Person, choices)
}

fn named_choices(kind: ChoiceKind, rows: &[Row], unnamed: &str, reader: &Reader) -> ChoiceGroup {
    let twins = details(rows, reader, DESCRIPTION_LENGTH);
    let choices = rows.iter().filter_map(|row| {
        let id = id_of(row)?;
        let name = text_of(row, "name").unwrap_or(unnamed);
        let twin = twins.get(&id).map(String::as_str).unwrap_or_default();
        Some(Choice {
            value: kind.value(id),
            name: name.to_owned(),
            label: label(name, twin),
        })
    });
    group(kind, choices.collect())
}

/// Their name, else their email address.
fn name_of_person(user: &Row) -> Option<&str> {
    text_of(user, "name").or_else(|| text_of(user, "email"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(rows: Value) -> Vec<Row> {
        let rows = rows.as_array().cloned().unwrap_or_default();
        rows.iter()
            .filter_map(|row| row.as_object().cloned())
            .collect()
    }

    fn labels(group: &ChoiceGroup) -> Vec<&str> {
        group
            .choices
            .iter()
            .map(|choice| choice.label.as_str())
            .collect()
    }

    #[test]
    fn a_schedule_says_who_is_on_call_in_it() {
        let id = Uuid::from_u128(1);
        let on_call = HashMap::from([
            (id, "Ada".to_owned()),
            (Uuid::from_u128(2), "grace@example.com".to_owned()),
        ]);
        let group = schedule_choices(
            &rows(json!([
                { "_id": id, "name": " Primary " },
                { "_id": Uuid::from_u128(2), "name": "Backup" },
                { "_id": Uuid::from_u128(3), "name": null },
            ])),
            &on_call,
            &Reader::default(),
        );
        assert_eq!(group.label, "On-call schedules");
        assert_eq!(
            labels(&group),
            [
                "Primary (Ada on call now)",
                "Backup (grace@example.com on call now)",
                "Unnamed schedule (nobody on call now)",
            ]
        );
        assert_eq!(group.choices[0].value, format!("schedule:{id}"));
        assert_eq!(group.choices[0].name, "Primary");
    }

    #[test]
    fn people_are_listed_once_and_the_member_is_marked() {
        let you = Uuid::from_u128(1);
        let member = |id: u128, name: &str| json!({ "userId": Uuid::from_u128(id), "user": { "name": name } });
        let group = person_choices(
            &rows(json!([
                member(3, "grace"),
                member(1, "Zoe"),
                member(2, "Ada"),
                member(3, "grace")
            ])),
            you,
        );
        assert_eq!(labels(&group), ["Ada", "grace", "Zoe (you)"]);
        assert_eq!(group.not_shown, 0);
        let many: Vec<Value> = (10..113)
            .map(|id| member(id, &format!("Person {id}")))
            .collect();
        let group = person_choices(&rows(json!(many)), you);
        assert_eq!((group.choices.len(), group.not_shown), (100, 3));
    }

    #[test]
    fn two_teams_of_one_name_are_told_apart() {
        let group = named_choices(
            ChoiceKind::Team,
            &rows(json!([
                { "_id": Uuid::from_u128(1), "name": "Platform", "description": "Runs the clusters" },
                { "_id": Uuid::from_u128(2), "name": "platform", "createdAt": "2026-11-05T17:30:00Z" },
                { "_id": Uuid::from_u128(3), "name": "Web" },
            ])),
            "Unnamed team",
            &Reader::default(),
        );
        assert_eq!(
            labels(&group),
            [
                "Platform · Runs the clusters",
                "platform · Created Nov 5, 2026",
                "Web"
            ]
        );
    }
}
