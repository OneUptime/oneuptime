//! What a page says of whom it reached, and of whom it did not (`nameOutcome`, `getSummary`).

use std::collections::HashMap;
use std::fmt;

use ou_notifications::on_call_pages::{PageError, PagedPerson, StartedPolicy};
use uuid::Uuid;

use super::targets::{unique, NamedTarget, Person, ResolvedTargets};
use super::{could_not_be_sent, OnCallPager};
use crate::escalation::{
    DirectPageNotPaged, DirectPageNotPagedReason, DirectPageOutcome, DirectPagePaged,
};

/// How many of the people paged a summary names before "and N others".
const MAX_NAMES_IN_SUMMARY: usize = 5;

impl Person {
    /// What a summary calls them: their name, else their email address.
    fn shown_as(&self) -> &str {
        [&self.name, &self.email]
            .into_iter()
            .filter_map(|text| text.as_deref().map(str::trim))
            .find(|text| !text.is_empty())
            .unwrap_or("Someone")
    }
}

/// A fault of the server's: why is in the log.
fn unknown_who_is_on_call(error: &dyn fmt::Display) -> PageError {
    tracing::error!(%error, "Who is on call now could not be worked out for a page");
    PageError::Failed
}

/// Everybody a page reached and did not, by name (`nameOutcome`).
#[derive(Debug, Default)]
pub(super) struct NamedOutcome {
    pub(super) paged: Vec<PagedPerson>,
    /// "Jane Doe", "Jane Doe (on call in Primary)", "Sam Lee (covering for Alex Kim)".
    pub(super) described: Vec<String>,
    pub(super) not_paged: Vec<String>,
}

impl OnCallPager {
    /// Who a page to each of these schedules goes to now, by name.
    pub(super) async fn on_call_now(
        &self,
        project_id: Uuid,
        schedule_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, String>, PageError> {
        let schedule_ids: Vec<String> = schedule_ids.iter().map(Uuid::to_string).collect();
        let on_call = self
            .engine
            .on_call_in_schedules(&project_id.to_string(), &schedule_ids)
            .await
            .map_err(|error| unknown_who_is_on_call(&error))?;
        let on_call: Vec<(Uuid, Uuid)> = on_call
            .iter()
            .filter_map(|(schedule, person)| {
                Some((
                    Uuid::parse_str(schedule).ok()?,
                    Uuid::parse_str(person).ok()?,
                ))
            })
            .collect();
        let ids: Vec<Uuid> = on_call.iter().map(|(_, person)| *person).collect();
        let people = self
            .people(&ids)
            .await
            .map_err(|error| unknown_who_is_on_call(&error))?;
        Ok(on_call
            .into_iter()
            .map(|(schedule, person)| {
                let name = people.get(&person).map_or("Someone", Person::shown_as);
                (schedule, name.to_string())
            })
            .collect())
    }

    async fn people(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, Person>, sqlx::Error> {
        let people: Vec<Person> =
            sqlx::query_as(r#"SELECT "_id", "name", "email" FROM "User" WHERE "_id" = ANY($1)"#)
                .bind(ids)
                .fetch_all(&self.pool)
                .await?;
        Ok(people
            .into_iter()
            .map(|person| (person.id, person))
            .collect())
    }

    /// Who a direct page reached and did not, by name (`nameOutcome`): the people from the
    /// project's users, the teams and schedules from what the page names.
    pub(super) async fn name_outcome(
        &self,
        outcome: &DirectPageOutcome,
        targets: &ResolvedTargets,
    ) -> Result<NamedOutcome, PageError> {
        let ids: Vec<Uuid> = outcome
            .paged
            .iter()
            .flat_map(|paged| [Some(&paged.user_id), paged.covering_for_user_id.as_ref()])
            .chain(
                outcome
                    .not_paged
                    .iter()
                    .map(|skipped| skipped.user_id.as_ref()),
            )
            .flatten()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        let people = self
            .people(&ids)
            .await
            .map_err(|error| could_not_be_sent(&error))?;
        let names = Names { people, targets };
        Ok(NamedOutcome {
            paged: outcome
                .paged
                .iter()
                .filter_map(|paged| names.paged(paged))
                .collect(),
            described: outcome
                .paged
                .iter()
                .map(|paged| names.describe(paged))
                .collect(),
            not_paged: unique(
                outcome
                    .not_paged
                    .iter()
                    .map(|skipped| names.why_not(skipped)),
            ),
        })
    }
}

/// The names of whom a page reached.
pub(super) struct Names<'a> {
    pub(super) people: HashMap<Uuid, Person>,
    pub(super) targets: &'a ResolvedTargets,
}

impl Names<'_> {
    fn person(&self, id: Option<&String>) -> Option<&Person> {
        self.people.get(&Uuid::parse_str(id?).ok()?)
    }

    fn of_person(&self, id: Option<&String>) -> &str {
        self.person(id).map_or("Someone", Person::shown_as)
    }

    fn of_target<'b>(&self, targets: &'b [NamedTarget], id: Option<&String>) -> Option<&'b str> {
        let id = Uuid::parse_str(id?).ok()?;
        targets
            .iter()
            .find(|target| target.id == id)
            .map(|target| target.name.as_str())
    }

    /// Somebody who was paged, for whoever asked; none when their id is not one.
    fn paged(&self, paged: &DirectPagePaged) -> Option<PagedPerson> {
        let user_id = Uuid::parse_str(&paged.user_id).ok()?;
        Some(PagedPerson {
            user_id,
            name: self.of_person(Some(&paged.user_id)).to_string(),
            email: self
                .person(Some(&paged.user_id))
                .and_then(|person| person.email.clone()),
            team: self
                .of_target(&self.targets.teams, paged.team_id.as_ref())
                .map(str::to_string),
        })
    }

    /// "Jane Doe (on call in Primary, covering for Alex Kim)" (`describePagedPerson`).
    pub(super) fn describe(&self, paged: &DirectPagePaged) -> String {
        let schedule = self.of_target(&self.targets.schedules, paged.schedule_id.as_ref());
        let team = self.of_target(&self.targets.teams, paged.team_id.as_ref());
        let mut notes = Vec::new();
        match (schedule, team) {
            (Some(schedule), _) => notes.push(format!("on call in {schedule}")),
            (None, Some(team)) => notes.push(format!("member of {team}")),
            (None, None) => {}
        }
        if paged.covering_for_user_id.is_some() {
            notes.push(format!(
                "covering for {}",
                self.of_person(paged.covering_for_user_id.as_ref())
            ));
        }
        let name = self.of_person(Some(&paged.user_id));
        if notes.is_empty() {
            name.to_string()
        } else {
            format!("{name} ({})", notes.join(", "))
        }
    }

    /// Why somebody, or a team or schedule, was not paged, as a sentence.
    pub(super) fn why_not(&self, skipped: &DirectPageNotPaged) -> String {
        let person = self.of_person(skipped.user_id.as_ref());
        match skipped.reason {
            DirectPageNotPagedReason::Away => match skipped.away_until {
                Some(until) => format!(
                    "{person} was not paged: they are away until {}, and nobody is named to cover for them.",
                    until.format("%Y-%m-%d %H:%M UTC")
                ),
                None => format!(
                    "{person} was not paged: they are away, and nobody is named to cover for them."
                ),
            },
            DirectPageNotPagedReason::NotAProjectMember => {
                format!("{person} was not paged: they are not a member of this project.")
            }
            DirectPageNotPagedReason::NobodyOnCall => format!(
                "Nobody is on call in schedule {} right now.",
                self.of_target(&self.targets.schedules, skipped.schedule_id.as_ref())
                    .unwrap_or("(unnamed)")
            ),
            DirectPageNotPagedReason::EmptyTeam => format!(
                "Team {} has no members.",
                self.of_target(&self.targets.teams, skipped.team_id.as_ref())
                    .unwrap_or("(unnamed)")
            ),
            // Node counted them as paged; nobody was told, so the page says so.
            DirectPageNotPagedReason::PageNotSent => format!(
                "{person} was not paged: none of their notification rules or methods could reach them."
            ),
        }
    }
}

/// The whole page in a few sentences: who was paged about what, which policies started, and who
/// was not paged and why (`getSummary`).
pub(super) fn summary_of(
    label: &str,
    paged: &[String],
    started: &[StartedPolicy],
    not_paged: &[String],
    is_observer_page: bool,
) -> String {
    let as_observers = if is_observer_page {
        " as observers"
    } else {
        ""
    };
    let mut sentences = Vec::new();
    if !paged.is_empty() {
        sentences.push(format!(
            "Paged {}{as_observers} about {label}.",
            join_names(paged)
        ));
    }
    if !started.is_empty() {
        let names: Vec<String> = started.iter().map(|policy| policy.name.clone()).collect();
        sentences.push(format!(
            "Started on-call {} {}{as_observers} for {label}.",
            if names.len() == 1 {
                "policy"
            } else {
                "policies"
            },
            join_names(&names)
        ));
    }
    if sentences.is_empty() {
        sentences.push(format!("Nobody was paged about {label}."));
    }
    sentences.extend(not_paged.iter().cloned());
    sentences.join(" ")
}

/// "A", "A and B", "A, B and C", and past five names "A, B, C, D, E and 3 others" (`joinNames`).
pub(super) fn join_names(names: &[String]) -> String {
    if names.len() > MAX_NAMES_IN_SUMMARY {
        let others = names.len() - MAX_NAMES_IN_SUMMARY;
        return format!(
            "{} and {others} {}",
            names[..MAX_NAMES_IN_SUMMARY].join(", "),
            if others == 1 { "other" } else { "others" }
        );
    }
    match names.split_last() {
        None => String::new(),
        Some((only, [])) => only.clone(),
        Some((last, before)) => format!("{} and {last}", before.join(", ")),
    }
}

/// A message as a sentence of its own, ending once (`asSentence`).
pub(super) fn as_sentence(message: &str) -> String {
    let trimmed = message.trim();
    if trimmed.ends_with(['.', '!', '?']) {
        trimmed.to_string()
    } else {
        format!("{trimmed}.")
    }
}
