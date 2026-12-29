//! Who is on call right now: `/oneuptime oncall` in Slack, "oncall" typed to the bot in Microsoft
//! Teams (Node's `WorkspaceOnCallNow`).
//!
//! > 👥 **On call now**
//! > - Database: nobody right now. **Ana Ruiz** is next, from Mon at 9:00 AM.
//! > - Primary: **Simon Lee** until Fri at 9:00 AM, then Ana Ruiz.
//!
//! It is read from each schedule's roster, which the server keeps current with overrides and
//! people who are away, so a chat and the Dashboard name the same person. Somebody only invited
//! to the project is paged by nothing until they join, so their turn is said as the gap it is,
//! and they are named by what was typed with their invitation, never by their address.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use ou_db_pg::DbError;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{display_name, invitee_name, member_name, pending_invitee_name};
use serde_json::{json, Value};

use crate::chat_answers::ChatAnswer;
use crate::chat_members::find_if_allowed;
use crate::chat_reader::{moment_of, text_of, ChatReader, Row};
use crate::workspace_message_time::date_and_time;

/// How many schedules an answer lists. It links to the rest.
const MAX_SCHEDULES: usize = 20;

/// How many of them a notification names.
const MAX_NAMED: usize = 3;

/// Somebody on a schedule's roster.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Person {
    name: String,
    /// The one who asks.
    is_reader: bool,
    /// Only invited to the project: the name typed for them, which can be none.
    invited_as: Option<String>,
}

/// A schedule, as its roster stands.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Schedule {
    name: String,
    link: Option<String>,
    current: Option<Person>,
    /// Who is on call after them, when it is somebody else.
    next: Option<Person>,
    hand_off_at: Option<DateTime<Utc>>,
    /// When the next shift starts, while nobody is on call.
    next_start_at: Option<DateTime<Utc>>,
}

/// The answer, before it is written.
#[derive(Debug)]
struct OnCallNow<'a> {
    schedules: Vec<Schedule>,
    /// There are more.
    is_cut: bool,
    /// The schedules' page in the Dashboard.
    link: Option<String>,
    product_name: &'a str,
}

impl ChatReader<'_> {
    /// Who is on call in each schedule the member may read, by name.
    pub(crate) async fn on_call_now(&self) -> Result<ChatAnswer, DbError> {
        let person = json!({ "_id": true, "name": true, "email": true });
        let select = json!({
            "_id": true, "name": true, "currentUserOnRoster": person, "nextUserOnRoster": person,
            "rosterHandoffAt": true, "rosterNextStartAt": true,
        });
        let rows = find_if_allowed(
            self.service,
            self.member,
            "OnCallDutyPolicySchedule",
            Row::new(),
            &select.as_object().cloned().unwrap_or_default(),
            &Row::from_iter([("name".to_owned(), Value::from("ASC"))]),
            u32::try_from(MAX_SCHEDULES + 1).unwrap_or(u32::MAX),
        )
        .await?;
        let Some(rows) = rows else {
            return Ok(ChatAnswer::plain(
                "You do not have permission to see the on-call schedules in this project. Ask a Project Admin for access to them.",
            ));
        };
        let is_cut = rows.len() > MAX_SCHEDULES;
        let mut people = HashMap::new();
        let mut schedules = Vec::new();
        for row in rows.iter().take(MAX_SCHEDULES) {
            for relation in ["currentUserOnRoster", "nextUserOnRoster"] {
                let Some((id, user)) = roster_person(row, relation) else {
                    continue;
                };
                if !people.contains_key(id) {
                    people.insert(id.to_owned(), self.person(id, user).await?);
                }
            }
            let page = |id| self.page(&format!("on-call-duty/schedules/{id}"));
            schedules.push(Schedule::read(
                row,
                &people,
                text_of(row, "_id").and_then(page),
            ));
        }
        let answer = OnCallNow {
            schedules,
            is_cut,
            // Every schedule, whatever filters its reader left there (`RememberedFilters.ts`).
            link: self.page("on-call-duty/schedules?filters=none"),
            product_name: self.product_name,
        };
        Ok(answer.written())
    }

    async fn person(&self, id: &str, user: &Row) -> Result<Person, DbError> {
        let project_id = self.member.project_id.to_string();
        let invited = pending_invitee_name(self.service, id, &project_id).await?;
        let name = match &invited {
            Some(typed) => invitee_name(typed.as_deref()),
            None => member_name(text_of(user, "name"), text_of(user, "email")),
        };
        Ok(Person {
            name: if name.is_empty() {
                "Someone".to_owned()
            } else {
                name
            },
            is_reader: id.eq_ignore_ascii_case(&self.member.user_id.to_string()),
            invited_as: invited.map(|typed| display_name(typed.as_deref())),
        })
    }
}

/// Who a schedule's row names, and what it holds of them.
fn roster_person<'a>(row: &'a Row, relation: &str) -> Option<(&'a str, &'a Row)> {
    let user = row.get(relation)?.as_object()?;
    Some((text_of(user, "_id")?, user))
}

impl Schedule {
    fn read(row: &Row, people: &HashMap<String, Person>, link: Option<String>) -> Self {
        let id_of = |relation| roster_person(row, relation).map(|(id, _)| id);
        let person = |id: &str| people.get(id).cloned();
        let (current, next) = (id_of("currentUserOnRoster"), id_of("nextUserOnRoster"));
        Self {
            name: text_of(row, "name")
                .unwrap_or("Unnamed schedule")
                .to_owned(),
            link,
            current: current.and_then(person),
            next: next.filter(|next| Some(*next) != current).and_then(person),
            hand_off_at: moment_of(row, "rosterHandoffAt"),
            next_start_at: moment_of(row, "rosterNextStartAt"),
        }
    }

    /// "Primary: **Simon Lee** until Fri at 9:00 AM, then Ana Ruiz."
    fn line(&self) -> MarkdownText {
        let name = MarkdownArg::Text(&self.name);
        let name = match &self.link {
            Some(link) => {
                FeedMarkdown::template(&["[", "](", ")"], &[name, MarkdownArg::Text(link)])
            }
            None => FeedMarkdown::template(&["", ""], &[name]),
        };
        let said = match &self.current {
            None => self.nobody(),
            Some(current) => match &current.invited_as {
                Some(_) => self.nobody_paged(current),
                None => self.on_call(current),
            },
        };
        FeedMarkdown::template(
            &["- ", ": ", ""],
            &[MarkdownArg::Markdown(&name), MarkdownArg::Markdown(&said)],
        )
    }

    fn nobody(&self) -> MarkdownText {
        let Some((next, from)) = self.next.as_ref().zip(self.next_start_at) else {
            return FeedMarkdown::template(&["nobody right now."], &[]);
        };
        let from = date_and_time(from);
        let from = MarkdownArg::Markdown(&from);
        if next.invited_as.is_some() {
            let why = next.why_not_paged(true);
            return FeedMarkdown::template(
                &[
                    "nobody right now, and nobody will be paged from ",
                    " either: ",
                    ".",
                ],
                &[from, MarkdownArg::Markdown(&why)],
            );
        }
        FeedMarkdown::template(
            &["nobody right now. ", " is next, from ", "."],
            &[MarkdownArg::Markdown(&next.shown()), from],
        )
    }

    /// The turn of somebody only invited.
    fn nobody_paged(&self, current: &Person) -> MarkdownText {
        let why = current.why_not_paged(false);
        let why = MarkdownArg::Markdown(&why);
        let Some(until) = self.hand_off_at.map(date_and_time) else {
            return FeedMarkdown::template(&["nobody is paged: ", "."], &[why]);
        };
        let until = MarkdownArg::Markdown(&until);
        // Whom a page reaches then.
        match self.next.as_ref().filter(|next| next.invited_as.is_none()) {
            Some(next) => FeedMarkdown::template(
                &["nobody is paged until ", ", when ", " takes over: ", "."],
                &[until, MarkdownArg::Markdown(&next.shown()), why],
            ),
            None => FeedMarkdown::template(&["nobody is paged until ", ": ", "."], &[until, why]),
        }
    }

    fn on_call(&self, current: &Person) -> MarkdownText {
        let current = current.shown();
        let current = MarkdownArg::Markdown(&current);
        let Some(until) = self.hand_off_at.map(date_and_time) else {
            return FeedMarkdown::template(&["", "."], &[current]);
        };
        let until = MarkdownArg::Markdown(&until);
        match &self.next {
            None => FeedMarkdown::template(&["", " until ", "."], &[current, until]),
            Some(next) if next.invited_as.is_some() => {
                let why = next.why_not_paged(true);
                FeedMarkdown::template(
                    &["", " until ", ", then nobody: ", "."],
                    &[current, until, MarkdownArg::Markdown(&why)],
                )
            }
            Some(next) => {
                let you = if next.is_reader { " (you)." } else { "." };
                FeedMarkdown::template(
                    &["", " until ", ", then ", you],
                    &[current, until, MarkdownArg::Text(&next.name)],
                )
            }
        }
    }
}

impl Person {
    /// "**Simon Lee**", and "(you)" for the one who asks.
    fn shown(&self) -> MarkdownText {
        let after = if self.is_reader { "** (you)" } else { "**" };
        FeedMarkdown::template(&["**", after], &[MarkdownArg::Text(&self.name)])
    }

    /// "**Ivy** is on call but hasn't joined the project yet"
    fn why_not_paged(&self, is_next: bool) -> MarkdownText {
        let name = self.invited_as.as_deref().unwrap_or_default();
        let after = match (name.is_empty(), is_next) {
            (true, true) => "the next person hasn't joined the project yet",
            (true, false) => "the person on call hasn't joined the project yet",
            (false, true) => "** is next but hasn't joined the project yet",
            (false, false) => "** is on call but hasn't joined the project yet",
        };
        if name.is_empty() {
            FeedMarkdown::template(&[after], &[])
        } else {
            FeedMarkdown::template(&["**", after], &[MarkdownArg::Text(name)])
        }
    }
}

impl OnCallNow<'_> {
    fn written(&self) -> ChatAnswer {
        let product_name = MarkdownArg::Text(self.product_name);
        if self.schedules.is_empty() {
            const NONE_YET: &str = "👥 **No on-call schedules yet.** ";
            const WHERE: &str = " under On-Call → On-Call Schedules.";
            let markdown = match &self.link {
                Some(link) => FeedMarkdown::template(
                    &[
                        &format!("{NONE_YET}[Add one in "),
                        "](",
                        &format!("){WHERE}"),
                    ],
                    &[product_name, MarkdownArg::Text(link)],
                ),
                None => FeedMarkdown::template(
                    &[&format!("{NONE_YET}Add one in "), WHERE],
                    &[product_name],
                ),
            };
            return ChatAnswer {
                markdown: markdown.into_string(),
                text: "No on-call schedules yet".to_owned(),
            };
        }
        let mut lines = vec![FeedMarkdown::template(&["👥 **On call now**"], &[])];
        lines.extend(self.schedules.iter().map(Schedule::line));
        let first = format!("These are the first {MAX_SCHEDULES} schedules. ");
        let footer = match (&self.link, self.is_cut) {
            (Some(link), true) => Some(FeedMarkdown::template(
                &[&format!("{first}[See them all in "), "](", ")."],
                &[product_name, MarkdownArg::Text(link)],
            )),
            (Some(link), false) => Some(FeedMarkdown::template(
                &["[Open the on-call schedules in ", "](", ")"],
                &[product_name, MarkdownArg::Text(link)],
            )),
            (None, true) => Some(FeedMarkdown::template(
                &[
                    &format!("{first}See them all in "),
                    ", under On-Call → On-Call Schedules.",
                ],
                &[product_name],
            )),
            (None, false) => None,
        };
        if let Some(footer) = footer {
            // A line right after a list is read as part of its last item.
            lines.extend([MarkdownText::default(), footer]);
        }
        let lines: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
        ChatAnswer {
            markdown: FeedMarkdown::join(&lines, "\n").into_string(),
            text: self.notification(),
        }
    }

    /// "On call now: nobody (Database), Simon Lee (Primary) and 4 more"
    fn notification(&self) -> String {
        let named: Vec<String> = self
            .schedules
            .iter()
            .take(MAX_NAMED)
            .map(|schedule| {
                let current = schedule.current.as_ref();
                let paged = current.filter(|person| person.invited_as.is_none());
                let name = paged.map_or("nobody", |person| person.name.as_str());
                format!("{name} ({})", schedule.name)
            })
            .collect();
        let more = self.schedules.len() - named.len();
        let tail = if self.is_cut {
            " and more".to_owned()
        } else if more > 0 {
            format!(" and {more} more")
        } else {
            String::new()
        };
        format!("On call now: {}{tail}", named.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRIDAY: &str = "{{DATE(2026-10-09T09:00:00Z, SHORT)}} at {{TIME(2026-10-09T09:00:00Z)}}";

    fn friday() -> Option<DateTime<Utc>> {
        DateTime::from_timestamp(1_791_536_400, 0)
    }

    fn person(name: &str) -> Person {
        Person {
            name: name.to_owned(),
            is_reader: false,
            invited_as: None,
        }
    }

    fn invited(typed: &str) -> Person {
        Person {
            invited_as: Some(typed.to_owned()),
            ..person(&invitee_name(Some(typed)))
        }
    }

    fn you(name: &str) -> Person {
        Person {
            is_reader: true,
            ..person(name)
        }
    }

    fn schedule(current: Option<Person>, next: Option<Person>) -> Schedule {
        Schedule {
            name: "Primary".to_owned(),
            link: None,
            current,
            next,
            hand_off_at: friday(),
            next_start_at: friday(),
        }
    }

    fn line(schedule: &Schedule) -> String {
        schedule.line().into_string()
    }

    #[test]
    fn a_schedule_says_who_is_on_call_until_when() {
        let ana = || Some(person("Ana Ruiz"));
        for (current, next, said) in [
            (ana(), None, format!("**Ana Ruiz** until {FRIDAY}.")),
            (
                Some(you("Simon *Lee*")),
                ana(),
                format!(r"**Simon \*Lee\*** (you) until {FRIDAY}, then Ana Ruiz."),
            ),
            (
                ana(),
                Some(you("Simon Lee")),
                format!("**Ana Ruiz** until {FRIDAY}, then Simon Lee (you)."),
            ),
            (None, None, "nobody right now.".to_owned()),
            (
                None,
                ana(),
                format!("nobody right now. **Ana Ruiz** is next, from {FRIDAY}."),
            ),
        ] {
            assert_eq!(line(&schedule(current, next)), format!("- Primary: {said}"));
        }
        let no_end = Schedule {
            hand_off_at: None,
            link: Some("https://ou.test/primary".to_owned()),
            ..schedule(ana(), None)
        };
        assert_eq!(
            line(&no_end),
            "- [Primary](https://ou.test/primary): **Ana Ruiz**."
        );
    }

    #[test]
    fn somebody_only_invited_is_a_gap() {
        let ana = || Some(person("Ana Ruiz"));
        for (current, next, said) in [
            (
                Some(invited("Ivy")),
                ana(),
                format!("nobody is paged until {FRIDAY}, when **Ana Ruiz** takes over: **Ivy** is on call but hasn't joined the project yet."),
            ),
            (
                Some(invited("")),
                Some(invited("Ivy")),
                format!("nobody is paged until {FRIDAY}: the person on call hasn't joined the project yet."),
            ),
            (
                ana(),
                Some(invited("Ivy")),
                format!("**Ana Ruiz** until {FRIDAY}, then nobody: **Ivy** is next but hasn't joined the project yet."),
            ),
            (
                None,
                Some(invited("")),
                format!("nobody right now, and nobody will be paged from {FRIDAY} either: the next person hasn't joined the project yet."),
            ),
        ] {
            assert_eq!(
                line(&schedule(current, next)),
                format!("- Primary: {said}")
            );
        }
        let no_end = Schedule {
            hand_off_at: None,
            ..schedule(Some(invited("Ivy")), None)
        };
        assert_eq!(
            line(&no_end),
            "- Primary: nobody is paged: **Ivy** is on call but hasn't joined the project yet."
        );
    }

    #[test]
    fn the_answer_links_to_the_schedules() {
        let now = |schedules: Vec<Schedule>, is_cut: bool, link: Option<&str>| {
            OnCallNow {
                schedules,
                is_cut,
                link: link.map(str::to_owned),
                product_name: "Acme Ops",
            }
            .written()
        };
        let link = Some("https://ou.test/s");
        let none = now(Vec::new(), false, link);
        assert_eq!(
            none.markdown,
            "👥 **No on-call schedules yet.** [Add one in Acme Ops](https://ou.test/s) under On-Call → On-Call Schedules."
        );
        assert_eq!(none.text, "No on-call schedules yet");
        assert_eq!(
            now(Vec::new(), false, None).markdown,
            "👥 **No on-call schedules yet.** Add one in Acme Ops under On-Call → On-Call Schedules."
        );

        let on_call = Schedule {
            hand_off_at: None,
            ..schedule(Some(person("Ana Ruiz")), None)
        };
        let gap = schedule(Some(invited("Ivy")), None);
        let one = now(vec![on_call.clone()], false, link);
        assert_eq!(
            one.markdown,
            "👥 **On call now**\n- Primary: **Ana Ruiz**.\n\n[Open the on-call schedules in Acme Ops](https://ou.test/s)"
        );
        assert_eq!(one.text, "On call now: Ana Ruiz (Primary)");
        let five = vec![
            gap.clone(),
            on_call.clone(),
            gap.clone(),
            gap,
            on_call.clone(),
        ];
        assert_eq!(
            now(five.clone(), false, None).text,
            "On call now: nobody (Primary), Ana Ruiz (Primary), nobody (Primary) and 2 more"
        );
        assert_eq!(
            now(five, true, None).text,
            "On call now: nobody (Primary), Ana Ruiz (Primary), nobody (Primary) and more"
        );
        let cut = now(vec![on_call.clone()], true, link).markdown;
        assert!(
            cut.ends_with(
                "\n\nThese are the first 20 schedules. [See them all in Acme Ops](https://ou.test/s)."
            ),
            "{cut}"
        );
        let cut = now(vec![on_call], true, None).markdown;
        assert!(
            cut.ends_with(
                "\n\nThese are the first 20 schedules. See them all in Acme Ops, under On-Call → On-Call Schedules."
            ),
            "{cut}"
        );
    }
}
