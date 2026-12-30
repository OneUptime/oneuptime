//! The people and groups a chat mentioned, as OneUptime pages them.

use std::collections::HashMap;

use ou_db_pg::workspace_messaging::WorkspaceType;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::about::unreadable;
use super::text::{MentionedGroup, MentionedPerson};
use super::{ChatPages, MAX_ROWS};
use crate::chat_members::ChatRefusal;
use crate::chat_reader::{id_of, text_of, Row};
use crate::on_call_pages::PageTargets;
use crate::workspace_refusal::workspace_display_name;

/// Somebody a chat mentioned, with what tells who they are in OneUptime.
#[derive(Debug, Clone)]
pub(crate) struct MentionedMember {
    pub(crate) person: MentionedPerson,
    /// The OneUptime account their chat account is connected to in the project.
    pub(crate) connected_user_id: Option<Uuid>,
    /// The email address the chat has for them, when no account is connected.
    pub(crate) email: Option<String>,
    /// Their name in the chat, read with the email address.
    pub(crate) chat_name: Option<String>,
}

impl MentionedMember {
    /// Their name in the chat: as it was mentioned, else as the chat has it.
    fn name(&self) -> Option<&str> {
        [Some(self.person.name.as_str()), self.chat_name.as_deref()]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|name| !name.is_empty())
    }

    fn email_key(&self) -> Option<String> {
        let email = self.email.as_deref()?.trim().to_lowercase();
        (!email.is_empty()).then_some(email)
    }
}

/// A member of the project a page reaches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PagedMember {
    pub(crate) user_id: Uuid,
    pub(crate) name: String,
}

/// The people a chat mentioned.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct NamedPeople {
    pub(crate) people: Vec<PagedMember>,
    /// Who cannot be paged, and what to do about it, each as a sentence for the form.
    pub(crate) not_told: Vec<String>,
}

/// A group that follows on-call schedules: whoever is on call in them is paged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PagedGroup {
    /// Without the "@".
    pub(crate) name: String,
    pub(crate) schedule_ids: Vec<Uuid>,
}

/// The groups a chat mentioned.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct NamedGroups {
    pub(crate) paged: Vec<PagedGroup>,
    pub(crate) not_paged: Vec<MentionedGroup>,
}

/// Whom a page from what was typed reaches: the people, and the schedules the groups follow,
/// each once.
pub(crate) fn targets_of(people: &NamedPeople, groups: &NamedGroups) -> PageTargets {
    let mut schedule_ids: Vec<Uuid> = Vec::new();
    for id in groups.paged.iter().flat_map(|group| &group.schedule_ids) {
        if !schedule_ids.contains(id) {
            schedule_ids.push(*id);
        }
    }
    PageTargets {
        user_ids: people.people.iter().map(|person| person.user_id).collect(),
        schedule_ids,
        ..PageTargets::default()
    }
}

/// Whom such a page reaches as the person who pages put it: the people by name, a group as it
/// was mentioned.
pub(crate) fn paged_names(people: &NamedPeople, groups: &NamedGroups) -> Vec<String> {
    let people = people.people.iter().map(|person| person.name.clone());
    let groups = groups.paged.iter().map(|group| format!("@{}", group.name));
    people.chain(groups).collect()
}

/// A OneUptime account a mention may be of.
#[derive(Debug)]
struct Account {
    id: Uuid,
    name: Option<String>,
    email: Option<String>,
    is_member: bool,
}

impl ChatPages<'_> {
    /// The OneUptime accounts the chat accounts of `ids` are connected to in the project.
    pub(crate) async fn connected_accounts(
        &self,
        ids: &[&str],
    ) -> Result<HashMap<String, Uuid>, ChatRefusal> {
        let rows: Vec<(String, Uuid)> = sqlx::query_as(
            r#"SELECT "workspaceUserId", "userId" FROM "WorkspaceUserAuthToken"
               WHERE "projectId" = $1 AND "workspaceType" = $2 AND "workspaceUserId" = ANY($3)
                 AND "userId" IS NOT NULL AND "createdByUserId" IS NULL AND "deletedAt" IS NULL
               ORDER BY "updatedAt""#,
        )
        .bind(self.reader.member.project_id)
        .bind(self.workspace.as_str())
        .bind(ids)
        .fetch_all(self.reader.pool)
        .await
        .map_err(|error| unreadable(&error))?;
        Ok(rows.into_iter().collect())
    }

    /// The people a chat mentioned, as members of the project: the account their chat account is
    /// connected to, else the one with the email address the chat has for them. Whoever is no
    /// member, or cannot be told, is said by name and never guessed.
    pub(crate) async fn people(
        &self,
        mentioned: &[MentionedMember],
    ) -> Result<NamedPeople, ChatRefusal> {
        let mut named = NamedPeople::default();
        let ids: Vec<Uuid> = mentioned
            .iter()
            .filter_map(|one| one.connected_user_id)
            .collect();
        let emails: Vec<String> = mentioned
            .iter()
            .filter_map(MentionedMember::email_key)
            .collect();
        let accounts: Vec<(Uuid, Option<String>, Option<String>, bool)> = sqlx::query_as(
            r#"SELECT u."_id", u."name", u."email", EXISTS (
                   SELECT 1 FROM "TeamMember" tm
                   WHERE tm."userId" = u."_id" AND tm."projectId" = $1 AND tm."deletedAt" IS NULL
                     AND tm."hasAcceptedInvitation" = TRUE
               )
               FROM "User" u
               WHERE u."deletedAt" IS NULL
                 AND (u."_id" = ANY($2) OR LOWER(u."email") = ANY($3))"#,
        )
        .bind(self.reader.member.project_id)
        .bind(&ids)
        .bind(&emails)
        .fetch_all(self.reader.pool)
        .await
        .map_err(|error| unreadable(&error))?;
        let accounts: Vec<Account> = accounts
            .into_iter()
            .map(|(id, name, email, is_member)| Account {
                id,
                name,
                email,
                is_member,
            })
            .collect();
        let product = self.reader.product_name;
        for one in mentioned {
            let who = one
                .name()
                .map_or("a person you mentioned".to_owned(), |name| {
                    format!("@{name}")
                });
            let email = one.email_key();
            let account = accounts.iter().find(|account| match one.connected_user_id {
                Some(id) => account.id == id,
                None => {
                    email.is_some() && account.email.as_ref().map(|own| own.to_lowercase()) == email
                }
            });
            match account {
                Some(account) if account.is_member => {
                    if named.people.iter().all(|person| person.user_id != account.id) {
                        named.people.push(PagedMember {
                            user_id: account.id,
                            name: account.shown_as().or(one.name()).unwrap_or("Someone").to_owned(),
                        });
                    }
                }
                None if one.connected_user_id.is_none() => named.not_told.push(format!(
                    "{product} can't tell who {who} is: their {} account isn't connected to {product}. Pick them below.",
                    workspace_display_name(self.workspace)
                )),
                _ => named.not_told.push(format!(
                    "{who} isn't a member of this project, so {product} can't page them."
                )),
            }
        }
        Ok(named)
    }

    /// The groups a chat mentioned. One that follows on-call schedules in the project is paged as
    /// those schedules, read as the member; @here and any other group is not paged.
    ///
    /// Microsoft Teams mentions a tag by an id of its own, so there a tag is found by its name
    /// too, when only one group has it.
    pub(crate) async fn groups(
        &self,
        mentioned: &[MentionedGroup],
    ) -> Result<NamedGroups, ChatRefusal> {
        let mut named = NamedGroups::default();
        if mentioned.iter().all(|group| group.id.is_empty()) {
            named.not_paged = mentioned.to_vec();
            return Ok(named);
        }
        let connected = self
            .rows(
                "WorkspaceUserGroup",
                Map::from_iter([("workspaceType".to_owned(), json!(self.workspace.as_str()))]),
                &json!({
                    "_id": true,
                    "workspaceGroupId": true,
                    "name": true,
                    "onCallDutyPolicySchedules": { "_id": true },
                }),
                MAX_ROWS,
            )
            .await?;
        let found: Vec<Option<&Row>> = mentioned
            .iter()
            .map(|group| self.connected_group(group, &connected))
            .collect();
        let followed: Vec<Uuid> = found
            .iter()
            .flatten()
            .flat_map(|row| schedules_of(row))
            .collect();
        let readable = self.readable_schedules(&followed).await?;
        let mut seen: Vec<Option<&str>> = Vec::new();
        for (group, row) in mentioned.iter().zip(found) {
            let mut schedule_ids: Vec<Uuid> = row.map(schedules_of).unwrap_or_default();
            schedule_ids.retain(|id| readable.contains(id));
            let Some(row) = row.filter(|_| !schedule_ids.is_empty()) else {
                named.not_paged.push(group.clone());
                continue;
            };
            // The same group, mentioned twice.
            if seen.contains(&text_of(row, "_id")) {
                continue;
            }
            seen.push(text_of(row, "_id"));
            let name = if group.name.is_empty() {
                text_of(row, "name").unwrap_or_default()
            } else {
                &group.name
            };
            named.paged.push(PagedGroup {
                name: name.to_owned(),
                schedule_ids,
            });
        }
        Ok(named)
    }

    fn connected_group<'a>(&self, group: &MentionedGroup, rows: &'a [Row]) -> Option<&'a Row> {
        if group.id.is_empty() {
            return None;
        }
        let by_id = rows
            .iter()
            .find(|row| text_of(row, "workspaceGroupId") == Some(group.id.as_str()));
        if by_id.is_some() || self.workspace != WorkspaceType::MicrosoftTeams {
            return by_id;
        }
        let name = group.name.trim().to_lowercase();
        let mut by_name = rows
            .iter()
            .filter(|row| text_of(row, "name").is_some_and(|own| own.to_lowercase() == name));
        by_name.next().filter(|_| by_name.next().is_none())
    }

    async fn readable_schedules(&self, ids: &[Uuid]) -> Result<Vec<Uuid>, ChatRefusal> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let query = Map::from_iter([(
            "_id".to_owned(),
            json!({ "_type": "Includes", "value": ids }),
        )]);
        let rows = self
            .rows(
                "OnCallDutyPolicySchedule",
                query,
                &json!({ "_id": true }),
                MAX_ROWS,
            )
            .await?;
        Ok(rows.iter().filter_map(id_of).collect())
    }
}

impl Account {
    fn shown_as(&self) -> Option<&str> {
        [&self.name, &self.email]
            .into_iter()
            .flatten()
            .map(|text| text.trim())
            .find(|text| !text.is_empty())
    }
}

/// The schedules a connected group follows.
fn schedules_of(row: &Row) -> Vec<Uuid> {
    let schedules = row
        .get("onCallDutyPolicySchedules")
        .and_then(Value::as_array);
    schedules
        .into_iter()
        .flatten()
        .filter_map(|schedule| id_of(schedule.as_object()?))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};

    use super::*;
    use crate::chat_members::ChatMember;
    use crate::chat_reader::ChatReader;
    use crate::on_call_pages::OnCallPagesRelay;

    #[tokio::test]
    async fn connected_accounts_ignores_links_with_a_creator(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project = Uuid::new_v4();
        let typed_user = Uuid::new_v4();
        let signed_user = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'Pages', $2, NOW(), NOW(), 1)"#,
        )
        .bind(project)
        .bind(format!("pages-{}", project.simple()))
        .execute(&pool)
        .await?;
        for (uid, tag) in [(typed_user, "typed"), (signed_user, "signed")] {
            sqlx::query(
                r#"INSERT INTO "User" ("_id", "email", "name", "slug", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
            )
            .bind(uid)
            .bind(format!("{tag}@example.com"))
            .bind(tag)
            .bind(format!("{tag}-{}", uid.simple()))
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "WorkspaceUserAuthToken" (
                   "_id", "projectId", "userId", "workspaceType", "workspaceUserId", "authToken",
                   "miscData", "createdByUserId", "createdAt", "updatedAt", "version"
               ) VALUES
                   ($1, $2, $3, 'Slack', 'U_TYPED', '', '{}'::jsonb, $3, NOW(), NOW(), 1),
                   ($4, $2, $5, 'Slack', 'U_SIGNED', '', '{}'::jsonb, NULL, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(typed_user)
        .bind(Uuid::new_v4())
        .bind(signed_user)
        .execute(&pool)
        .await?;

        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let member = ChatMember {
            project_id: project,
            user_id: signed_user,
            props: InteractionProps::root(),
        };
        let relay = OnCallPagesRelay::default();
        let pages = ChatPages {
            reader: ChatReader {
                pool: &pool,
                service: &service,
                member: &member,
                product_name: "OneUptime",
                base_url: None,
            },
            products: None,
            workspace: WorkspaceType::Slack,
            on_call: &relay,
        };
        let accounts = pages
            .connected_accounts(&["U_TYPED", "U_SIGNED"])
            .await
            .map_err(|err| format!("{err:?}"))?;
        assert!(!accounts.contains_key("U_TYPED"));
        assert_eq!(accounts.get("U_SIGNED"), Some(&signed_user));
        Ok(())
    }
}
