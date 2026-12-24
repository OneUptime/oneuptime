//! Whom a page names, as whoever asks reads it (`resolveTargets`).

use std::collections::{HashMap, HashSet};

use ou_db_pg::PgRow;
use ou_notifications::on_call_pages::{PageError, PageRequest};
use serde_json::{json, Map, Value};
use sqlx::Row as _;
use uuid::Uuid;

use super::{could_not_be_sent, id_of, refused, select_of, table, text, OnCallPager};
use crate::escalation::DirectPageTargets;

/// A person of the project, or whom a page reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Person {
    pub(super) id: Uuid,
    pub(super) name: Option<String>,
    pub(super) email: Option<String>,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for Person {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("_id")?,
            name: row.try_get("name")?,
            email: row.try_get("email")?,
        })
    }
}

/// A team, schedule or policy whoever asks may read, by its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NamedTarget {
    pub(super) id: Uuid,
    pub(super) name: String,
}

/// Whom a page names, as they were found (`ResolvedTargets`).
#[derive(Debug, Default)]
pub(super) struct ResolvedTargets {
    pub(super) people: Vec<Person>,
    pub(super) teams: Vec<NamedTarget>,
    pub(super) schedules: Vec<NamedTarget>,
    pub(super) policies: Vec<NamedTarget>,
    /// What was named and cannot be paged, each as a sentence.
    pub(super) not_found: Vec<String>,
}

impl ResolvedTargets {
    pub(super) fn is_empty(&self) -> bool {
        self.policies.is_empty() && self.direct().count() == 0
    }

    /// Whom the page reaches with no policy behind it.
    pub(super) fn direct(&self) -> DirectPageTargets {
        let ids = |targets: &[NamedTarget]| targets.iter().map(|t| t.id.to_string()).collect();
        DirectPageTargets {
            user_ids: self.people.iter().map(|p| p.id.to_string()).collect(),
            team_ids: ids(&self.teams),
            schedule_ids: ids(&self.schedules),
        }
    }
}

impl OnCallPager {
    /// Everything the page names. A team, schedule or policy whoever asks may not read is not
    /// found, exactly as one that is not there. People are held to the project's members.
    pub(super) async fn resolve_targets(
        &self,
        request: &PageRequest,
    ) -> Result<ResolvedTargets, PageError> {
        let named = &request.targets;
        let mut targets = ResolvedTargets::default();
        self.resolve_people(request, &mut targets).await?;
        let teams = self
            .read_named(request, "Team", &named.team_ids, &[])
            .await?;
        for (id, row) in teams {
            match row {
                Some(row) => targets.teams.push(target_of(&row, id, "Unnamed team")),
                None => targets.not_found.push(format!("No team has the ID {id}.")),
            }
        }
        let schedules = self
            .read_named(
                request,
                "OnCallDutyPolicySchedule",
                &named.schedule_ids,
                &[],
            )
            .await?;
        for (id, row) in schedules {
            match row {
                Some(row) => targets
                    .schedules
                    .push(target_of(&row, id, "Unnamed schedule")),
                None => targets
                    .not_found
                    .push(format!("No on-call schedule has the ID {id}.")),
            }
        }
        let policies = self
            .read_named(
                request,
                "OnCallDutyPolicy",
                &named.policy_ids,
                &["isArchived"],
            )
            .await?;
        for (id, row) in policies {
            let Some(row) = row else {
                targets
                    .not_found
                    .push(format!("No on-call policy has the ID {id}."));
                continue;
            };
            let policy = target_of(&row, id, "Unnamed policy");
            if row.get("isArchived") == Some(&Value::Bool(true)) {
                targets.not_found.push(format!(
                    "On-call policy {} is archived, so it pages no one.",
                    policy.name
                ));
            } else {
                targets.policies.push(policy);
            }
        }
        Ok(targets)
    }

    /// The people named by id or by the email address they sign in with. Somebody who is not a
    /// member - they left, never accepted, or the id is nobody's - is answered the same way:
    /// whether an id is somebody's outside the project is nobody's to learn here.
    async fn resolve_people(
        &self,
        request: &PageRequest,
        targets: &mut ResolvedTargets,
    ) -> Result<(), PageError> {
        let ids = unique(request.targets.user_ids.iter().copied());
        let emails = request.targets.user_emails.iter();
        let emails = unique(
            emails
                .map(|email| email.trim().to_lowercase())
                .filter(|email| !email.is_empty()),
        );
        if ids.is_empty() && emails.is_empty() {
            return Ok(());
        }
        let members: Vec<Person> = sqlx::query_as(
            r#"SELECT DISTINCT u."_id", u."name", u."email"
               FROM "TeamMember" tm
               JOIN "User" u ON u."_id" = tm."userId" AND u."deletedAt" IS NULL
               WHERE tm."projectId" = $1 AND tm."deletedAt" IS NULL
                 AND tm."hasAcceptedInvitation" = TRUE
                 AND (u."_id" = ANY($2) OR LOWER(u."email") = ANY($3))"#,
        )
        .bind(request.project_id)
        .bind(&ids)
        .bind(&emails)
        .fetch_all(&self.pool)
        .await
        .map_err(|error| could_not_be_sent(&error))?;
        let mut add = |member: Option<&Person>, not_found: String| match member {
            Some(member) => {
                if !targets.people.iter().any(|person| person.id == member.id) {
                    targets.people.push(member.clone());
                }
            }
            None => targets.not_found.push(not_found),
        };
        for id in ids {
            add(
                members.iter().find(|member| member.id == id),
                format!("No member of this project has the ID {id}."),
            );
        }
        for email in emails {
            add(
                members.iter().find(|member| {
                    member
                        .email
                        .as_deref()
                        .is_some_and(|own| own.to_lowercase() == email)
                }),
                format!("No member of this project has the email {email}."),
            );
        }
        Ok(())
    }

    /// The rows of `table_name` that `ids` name, each id once with its row as whoever asks reads
    /// it, in the order they were named.
    async fn read_named(
        &self,
        request: &PageRequest,
        table_name: &str,
        ids: &[Uuid],
        more_columns: &[&str],
    ) -> Result<Vec<(Uuid, Option<PgRow>)>, PageError> {
        let ids = unique(ids.iter().copied());
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let query = Map::from_iter([
            (
                "_id".to_string(),
                json!({ "_type": "Includes", "value": ids }),
            ),
            ("projectId".to_string(), json!(request.project_id)),
        ]);
        let mut columns = vec!["_id", "name"];
        columns.extend(more_columns);
        let found = self
            .service
            .find_by(
                table(table_name)?,
                query,
                Some(&select_of(&columns)),
                None,
                0,
                u32::try_from(ids.len()).unwrap_or(u32::MAX),
                &request.props,
                false,
            )
            .await
            .map_err(refused)?;
        let mut rows: HashMap<Uuid, PgRow> = found
            .rows
            .into_iter()
            .filter_map(|row| Some((id_of(&row)?, row)))
            .collect();
        Ok(ids.into_iter().map(|id| (id, rows.remove(&id))).collect())
    }
}

fn target_of(row: &PgRow, id: Uuid, unnamed: &str) -> NamedTarget {
    NamedTarget {
        id,
        name: text(row, "name").unwrap_or_else(|| unnamed.to_string()),
    }
}

/// Each once, in order.
pub(super) fn unique<T: Clone + Eq + std::hash::Hash>(items: impl Iterator<Item = T>) -> Vec<T> {
    let mut seen = HashSet::new();
    items.filter(|item| seen.insert(item.clone())).collect()
}
