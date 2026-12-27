//! Assign Role: gives somebody a role on an incident, as the dashboard's Roles card does (Node's
//! `WorkspaceIncidentActions.getRoleForm` and `assignRole`).
//!
//! A role that takes one person moves to whoever is picked. It is handed on in one write, so it is
//! never without a holder nor with two. Of several who hold it, from before it took one person, one
//! hands it on and the others are taken off.

use std::collections::HashSet;

use ou_db_pg::table_permission::{check_model_permissions, column_who_may, ModelPermissions};
use ou_db_pg::{find_table, DatabaseRequestType, DbError};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{member_name, user_name_parts};
use serde_json::{json, Value};
use uuid::Uuid;

use super::{
    bold_names, id_in, id_value, problem, row_of, unreadable, Asks, FormAbout, FormChoice,
    FormField, FormProblems, FormSent, FormView,
};
use crate::chat_answers::{bold_link, ChatAnswer, PressedRecord};
use crate::chat_members::{
    delete_as_member, try_find_readable, update_as_member, write_refusal, ChatRefusal,
};
use crate::chat_pages::join_names;
use crate::chat_reader::{id_of, text_of, Row};

const ROLE: &str = "incidentRole";
const PERSON: &str = "incidentRolePerson";

/// Who has which role on an incident: a row gives somebody one.
const HOLDERS: &str = "IncidentMember";

const ROLE_COLUMNS: [&str; 4] = ["_id", "name", "isPrimaryRole", "canAssignMultipleUsers"];

/// The most people the form lists: Slack shows 100 options.
const MAX_PEOPLE: usize = 100;

/// How many of the roles that take one person the form names.
const MAX_ROLES_NAMED: usize = 3;

/// The most rows of a table that are read for the form.
const MAX_ROWS: u32 = 10_000;

/// A role of the project's.
struct Role {
    id: Uuid,
    name: String,
    /// One that does not moves to whoever is given it.
    takes_several: bool,
}

/// Somebody who has a role on the incident.
struct Holder {
    /// The row that gives it to them.
    id: Uuid,
    role_id: Uuid,
    role: String,
    person_id: Uuid,
    name: String,
}

/// Somebody the form offers.
struct Person {
    id: Uuid,
    name: String,
}

impl Role {
    fn of(row: &Row) -> Option<Self> {
        Some(Self {
            id: id_of(row)?,
            name: text_of(row, "name")?.to_owned(),
            takes_several: is_true(row, "canAssignMultipleUsers") && !is_true(row, "isPrimaryRole"),
        })
    }
}

impl Holder {
    fn of(row: &Row) -> Option<Self> {
        let role = row.get("incidentRole").and_then(Value::as_object);
        let role = role.and_then(|role| text_of(role, "name"));
        Some(Self {
            id: id_of(row)?,
            role_id: id_under(row, "incidentRoleId")?,
            role: role.unwrap_or("Role").to_owned(),
            person_id: id_under(row, "userId")?,
            name: name_of_user(row),
        })
    }
}

fn is_true(row: &Row, column: &str) -> bool {
    row.get(column) == Some(&Value::Bool(true))
}

fn id_under(row: &Row, column: &str) -> Option<Uuid> {
    Uuid::try_parse(text_of(row, column)?).ok()
}

/// What a person is called: as every line in a channel names them, never by their address.
fn called(name: Option<&str>, email: Option<&str>) -> String {
    let name = member_name(name, email);
    if name.is_empty() {
        "Someone".to_owned()
    } else {
        name
    }
}

/// What the person a row names in `user` is called.
fn name_of_user(row: &Row) -> String {
    let user = row.get("user").and_then(Value::as_object);
    let column = |column| user.and_then(|user| text_of(user, column));
    called(column("name"), column("email"))
}

pub(super) fn problems(sent: &Row) -> FormProblems {
    [(ROLE, "Pick a role."), (PERSON, "Pick a person.")]
        .into_iter()
        .filter(|(field, _)| id_in(sent, &[field]).is_none())
        .map(|(field, words)| problem(field, words))
        .collect()
}

impl FormAbout<'_> {
    /// The incident, for a member who may read it and give somebody a role on it.
    async fn incident_to_staff(&self, action: &str) -> Result<PressedRecord, ChatRefusal> {
        let row = row_of([("incidentId", id_value(self.id))]);
        self.may_create(HOLDERS, row, action).await?;
        self.read(&["title"], action).await?;
        self.record(action).await
    }

    /// The roles that can be given, the primary one first.
    async fn roles(&self) -> Result<Vec<Role>, DbError> {
        // Offered for a new pick: never an archived one.
        let offered = row_of([("isArchived", json!(false))]);
        let limit = usize::try_from(MAX_ROWS).unwrap_or(usize::MAX);
        let mut roles = self
            .reader()
            .find(
                "IncidentRole",
                offered,
                &ROLE_COLUMNS,
                ("name", "ASC"),
                limit,
            )
            .await?;
        roles.sort_by_key(|role| !is_true(role, "isPrimaryRole"));
        Ok(roles.iter().filter_map(Role::of).collect())
    }

    /// The rows of a table that name people, as the member reads them; none when they may not.
    async fn rows_with_people<const N: usize>(
        &self,
        table: &str,
        query: Row,
        columns: [(&str, Value); N],
    ) -> Result<Vec<Row>, DbError> {
        let mut select = row_of(columns);
        select.insert("_id".to_owned(), json!(true));
        select.insert("userId".to_owned(), json!(true));
        select.insert(
            "user".to_owned(),
            json!({ "_id": true, "name": true, "email": true }),
        );
        let in_order = row_of([("createdAt", json!("ASC"))]);
        let (service, member) = (self.forms.service, self.forms.member);
        try_find_readable(service, member, table, query, &select, &in_order, MAX_ROWS).await
    }

    /// Who has a role on the incident, in the order they were given it.
    async fn holders(&self) -> Result<Vec<Holder>, DbError> {
        let of_incident = row_of([("incidentId", id_value(self.id))]);
        let role = [
            ("incidentRoleId", json!(true)),
            ("incidentRole", json!({ "_id": true, "name": true })),
        ];
        let rows = self.rows_with_people(HOLDERS, of_incident, role).await?;
        Ok(rows.iter().filter_map(Holder::of).collect())
    }

    /// Everybody in the project, each once and by name; whoever opened the form first, as "I'll
    /// take it" is what most people pick.
    async fn people(&self) -> Result<Vec<Person>, DbError> {
        let accepted = row_of([("hasAcceptedInvitation", json!(true))]);
        let rows = self.rows_with_people("TeamMember", accepted, []).await?;
        let mut seen = HashSet::new();
        let mut people: Vec<Person> = rows
            .iter()
            .filter_map(|row| {
                let id = id_under(row, "userId").filter(|id| seen.insert(*id))?;
                let name = name_of_user(row);
                Some(Person { id, name })
            })
            .collect();
        let you = self.forms.member.user_id;
        people.sort_by_cached_key(|person| {
            let name = person.name.clone();
            (person.id != you, name.to_lowercase(), name)
        });
        Ok(people)
    }

    pub(super) async fn role_form(&self) -> Result<FormView, ChatRefusal> {
        let action = self.press.action();
        let record = self.incident_to_staff(&action).await?;
        let (roles, holders, people) =
            tokio::try_join!(self.roles(), self.holders(), self.people())
                .map_err(|error| unreadable(&error))?;
        let product = self.forms.product_name;
        let Some(first) = roles.first() else {
            return Err(ChatRefusal::Said(format!(
                "This project has no incident roles you can assign. Add one in {product} under Incidents → Settings → Fields & Workflow → Incident Roles, or ask a Project Admin for access to them."
            )));
        };
        let role = Asks::One {
            picked: Some(first.id.to_string()),
            choices: roles
                .iter()
                .map(|role| FormChoice::new(role.id, role.name.as_str()))
                .collect(),
        };
        let you = self.forms.member.user_id;
        let is_listed = people.first().is_some_and(|person| person.id == you);
        let person = Asks::One {
            picked: is_listed.then(|| you.to_string()),
            choices: people
                .iter()
                .take(MAX_PEOPLE)
                .map(|person| {
                    let you = if person.id == you { " (you)" } else { "" };
                    FormChoice::new(person.id, format!("{}{you}", person.name))
                })
                .collect(),
        };
        let not_listed = match people.len().saturating_sub(MAX_PEOPLE) {
            0 => String::new(),
            1 => format!("1 more person isn't listed: assign them in {product}."),
            more => format!("{more} more people aren't listed: assign them in {product}."),
        };
        let hint = format!("{} {not_listed}", role_hint(&roles));
        let heading = [Some(record.heading), holders_line(&holders)];
        let heading: Vec<MarkdownArg<'_>> = heading
            .iter()
            .flatten()
            .map(MarkdownArg::Markdown)
            .collect();
        Ok(FormView {
            title: "Assign Role",
            heading: Some(FeedMarkdown::join(&heading, "\n")),
            fields: vec![
                FormField::new(ROLE, "Role", "Select a role", role),
                FormField::new(PERSON, "Person", "Select a person", person).hint(hint.trim()),
            ],
            note: None,
        })
    }

    pub(super) async fn send_role(&self, sent: &Row) -> Result<FormSent, ChatRefusal> {
        let (Some(role_id), Some(person_id)) = (id_in(sent, &[ROLE]), id_in(sent, &[PERSON]))
        else {
            return Ok(FormSent::Wrong(problems(sent)));
        };
        let action = self.press.action();
        let record = self.incident_to_staff(&action).await?;
        let row = self
            .picked("IncidentRole", role_id, &ROLE_COLUMNS, "role")
            .await?;
        let role = Role::of(&row).ok_or_else(|| self.not_available("role"))?;
        let holders = self.holders().await.map_err(|error| unreadable(&error))?;
        let person = user_name_parts(self.forms.service, &person_id.to_string())
            .await
            .map_err(|error| unreadable(&error))?;
        let (name, email) = person.unwrap_or_default();
        let person = called(name.as_deref(), email.as_deref());

        let of_role = holders
            .into_iter()
            .filter(|holder| holder.role_id == role_id);
        let (theirs, mut others): (Vec<Holder>, Vec<Holder>) =
            of_role.partition(|holder| holder.person_id == person_id);
        if role.takes_several {
            others.clear();
        }
        let has_it = !theirs.is_empty();
        if has_it && others.is_empty() {
            return Ok(FormSent::Unchanged(answer(
                &person,
                &role,
                &record,
                false,
                &[],
            )));
        }
        let (service, member) = (self.forms.service, self.forms.member);
        // One of them hands the role on, for it takes no second person; the others are taken off.
        let (from, taken_off) = others.split_at(usize::from(!has_it && !others.is_empty()));
        if !from.is_empty() {
            self.may_move(&role, from, DatabaseRequestType::Update)?;
        }
        if !taken_off.is_empty() {
            self.may_move(&role, taken_off, DatabaseRequestType::Delete)?;
        }
        if let Some(holder) = from.first() {
            let to = row_of([("userId", id_value(person_id))]);
            update_as_member(service, member, HOLDERS, holder.id, to, &action).await?;
        } else if !has_it {
            let row = row_of([
                ("incidentId", id_value(self.id)),
                ("userId", id_value(person_id)),
                ("incidentRoleId", id_value(role_id)),
            ]);
            self.create(HOLDERS, row, &action).await?;
        }
        for holder in taken_off {
            let action = format!("take {} off {}", holder.name, role.name);
            delete_as_member(service, member, HOLDERS, holder.id, &action).await?;
        }
        Ok(FormSent::Done(answer(
            &person, &role, &record, true, &others,
        )))
    }

    /// Whether the member may take a role that takes one person from whoever has it: handing it
    /// on changes their row, and taking several people off it deletes theirs. A refusal names the
    /// role and the people, which the table's own does not know.
    fn may_move(
        &self,
        role: &Role,
        holders: &[Holder],
        change: DatabaseRequestType,
    ) -> Result<(), ChatRefusal> {
        let names: Vec<&str> = holders.iter().map(|holder| holder.name.as_str()).collect();
        let names = join_names(&names);
        let what = if change == DatabaseRequestType::Update {
            format!("reassign it from {names}")
        } else {
            format!("take {names} off it")
        };
        let table = find_table(HOLDERS)
            .ok_or_else(|| DbError::Database(format!("{HOLDERS} is not in the schema")));
        let permissions = table
            .map(ModelPermissions::for_table)
            .map_err(|error| write_refusal(error, &what))?;
        match check_model_permissions(&permissions, &self.forms.member.props, change) {
            Err(DbError::NotAuthorized(_)) => {
                let who_may = column_who_may(change.verb(), &permissions.names(change));
                Err(ChatRefusal::Said(format!(
                    "{} takes one person, and you do not have permission to {what}. {who_may}",
                    role.name
                )))
            }
            answer => answer.map_err(|error| write_refusal(error, &what)),
        }
    }
}

/// "👤 **Ana** is now **Incident Commander** on **Incident INC-42**, in place of **Bob**."; or
/// that they had it already, unless it `is_new`.
fn answer(
    person: &str,
    role: &Role,
    record: &PressedRecord,
    is_new: bool,
    in_place_of: &[Holder],
) -> ChatAnswer {
    let (icon, when, stop) = if is_new {
        ("👤 ", "now", ".")
    } else {
        ("", "already", ". Nothing changed.")
    };
    let end = if in_place_of.is_empty() {
        MarkdownText::default()
    } else {
        let names: Vec<&str> = in_place_of.iter().map(|had| had.name.as_str()).collect();
        let names = bold_names(&names);
        FeedMarkdown::template(&[", in place of ", ""], &[MarkdownArg::Markdown(&names)])
    };
    let (person_name, role_name) = (bold_link(person, None), bold_link(&role.name, None));
    ChatAnswer {
        markdown: FeedMarkdown::template(
            &[icon, &format!(" is {when} "), " on ", "", stop],
            &[
                MarkdownArg::Markdown(&person_name),
                MarkdownArg::Markdown(&role_name),
                MarkdownArg::Markdown(&record.name),
                MarkdownArg::Markdown(&end),
            ],
        )
        .into_string(),
        text: format!("{person} is {when} {} on {}", role.name, record.label),
    }
}

/// Who has which role: "👤 Incident Commander: **Ana** and **Bob** · Scribe: **Cy**".
fn holders_line(holders: &[Holder]) -> Option<MarkdownText> {
    let roles = ou_config::each_once(holders.iter().map(|holder| (holder.role_id, &holder.role)));
    let roles: Vec<MarkdownText> = roles
        .into_iter()
        .map(|(id, role)| {
            let of_role = holders.iter().filter(|holder| holder.role_id == id);
            let names: Vec<&str> = of_role.map(|holder| holder.name.as_str()).collect();
            let names = bold_names(&names);
            let parts = [MarkdownArg::Text(role), MarkdownArg::Markdown(&names)];
            FeedMarkdown::template(&["", ": ", ""], &parts)
        })
        .collect();
    let roles: Vec<MarkdownArg<'_>> = roles.iter().map(MarkdownArg::Markdown).collect();
    let line = FeedMarkdown::join(&roles, " · ");
    (!holders.is_empty())
        .then(|| FeedMarkdown::template(&["👤 ", ""], &[MarkdownArg::Markdown(&line)]))
}

/// Which roles take one person, and what picking somebody for one does; nothing when every role
/// takes several.
fn role_hint(roles: &[Role]) -> String {
    let one_person = roles.iter().filter(|role| !role.takes_several);
    let mut names: Vec<String> = one_person.map(|role| role.name.clone()).collect();
    let take = match names.len() {
        0 => return String::new(),
        1 => "takes one person",
        _ => "take one person each",
    };
    let more = names.len().saturating_sub(MAX_ROLES_NAMED);
    names.truncate(MAX_ROLES_NAMED);
    if more > 0 {
        let roles = if more == 1 { "role" } else { "roles" };
        names.push(format!("{more} more {roles}"));
    }
    format!(
        "{} {take}: picking someone replaces whoever has it.",
        join_names(&names)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn role(name: &str, takes_several: bool) -> Role {
        Role {
            id: Uuid::nil(),
            name: name.to_owned(),
            takes_several,
        }
    }

    fn holder(role: u128, role_name: &str, name: &str) -> Holder {
        Holder {
            id: Uuid::nil(),
            role_id: Uuid::from_u128(role),
            role: role_name.to_owned(),
            person_id: Uuid::nil(),
            name: name.to_owned(),
        }
    }

    #[test]
    fn the_form_says_which_roles_take_one_person() {
        let replaces = "picking someone replaces whoever has it.";
        assert_eq!(role_hint(&[role("Responder", true)]), "");
        assert_eq!(
            role_hint(&[role("Incident Commander", false), role("Responder", true)]),
            format!("Incident Commander takes one person: {replaces}")
        );
        let mut roles: Vec<Role> = ["A", "B", "C"].map(|name| role(name, false)).into();
        assert_eq!(
            role_hint(&roles),
            format!("A, B and C take one person each: {replaces}")
        );
        roles.push(role("D", false));
        assert_eq!(
            role_hint(&roles),
            format!("A, B, C and 1 more role take one person each: {replaces}")
        );
        roles.push(role("E", false));
        assert_eq!(
            role_hint(&roles),
            format!("A, B, C and 2 more roles take one person each: {replaces}")
        );
    }

    #[test]
    fn the_form_says_who_has_which_role() {
        assert_eq!(holders_line(&[]), None);
        let line = holders_line(&[
            holder(1, "Incident Commander", "Ana"),
            holder(2, "Scribe", "Cy"),
            holder(1, "Incident Commander", "Bob *"),
        ]);
        assert_eq!(
            line.map(MarkdownText::into_string).as_deref(),
            Some(r"👤 Incident Commander: **Ana** and **Bob \*** · Scribe: **Cy**")
        );
    }

    #[test]
    fn a_role_and_a_person_have_to_be_picked() {
        let sent = |role: &str, person: &str| {
            problems(&row_of([(ROLE, json!(role)), (PERSON, json!(person))]))
        };
        let id = Uuid::from_u128(7).to_string();
        assert_eq!(sent(&id, &id), []);
        assert_eq!(sent(&id, ""), [problem(PERSON, "Pick a person.")]);
        assert_eq!(
            sent("Commander", ""),
            [
                problem(ROLE, "Pick a role."),
                problem(PERSON, "Pick a person.")
            ]
        );
    }
}
