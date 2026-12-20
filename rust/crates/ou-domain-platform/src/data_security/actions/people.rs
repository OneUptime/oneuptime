//! Reading project members, teams and labels by name as the caller
//! (Node's `DataSecurityActionShared.findNamedPeople` and `DataSecurityRuleTools.findLabels`
//! at `9d77202ce4e`).

use super::gates::ActionContext;
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow, PgService};
use ou_model_hooks::feed::{member_name, FEED_INVITEE_UNNAMED};
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Maximum members, teams or labels read when matching names (`PEOPLE_READ_LIMIT` / `LABEL_READ_LIMIT`).
const READ_LIMIT: u32 = 1000;
const FEED_NOBODY_NAMED: &str = "Somebody";

/// One resolved member or team (`NamedPerson`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedPerson {
    pub id: Uuid,
    /// Display name as shown on a card (never an email address for users).
    pub name: String,
}

/// Resolution result for a list of people/team names (`NamedPeople`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NamedPeople {
    pub users: Vec<NamedPerson>,
    pub teams: Vec<NamedPerson>,
    pub not_found: Vec<String>,
}

/// One resolved label (`NamedLabel`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedLabel {
    pub id: Uuid,
    pub name: String,
}

/// Resolution result for a list of label names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NamedLabels {
    pub labels: Vec<NamedLabel>,
    pub not_found: Vec<String>,
}

fn select_map(cols: &[&str]) -> Map<String, Value> {
    cols.iter()
        .map(|col| ((*col).to_string(), Value::Bool(true)))
        .collect()
}

fn row_uuid(row: &PgRow, col: &str) -> Option<Uuid> {
    row.get(col)
        .and_then(ou_db_pg::relation_id::read)
        .and_then(|s| Uuid::parse_str(&s).ok())
}

fn row_str(row: &PgRow, col: &str) -> Option<String> {
    row.get(col)
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Reads `FeedPersonName.getText` for a member user in `project_id`.
/// Because `findNamedPeople` only looks at accepted `TeamMember` rows, the user is normally an
/// accepted member, so we still check pending status in case of edge cases and format via
/// `ou_model_hooks::feed::member_name` (never exposing an email address).
pub async fn feed_person_text(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    user_id: Uuid,
    name: Option<&str>,
    email: Option<&str>,
) -> String {
    let accepted: Result<bool, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT EXISTS(
             SELECT 1 FROM "TeamMember"
             WHERE "projectId" = $1 AND "userId" = $2
               AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL
           )"#,
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_one(pool)
    .await;

    match accepted {
        Ok(true) => {
            let text = member_name(name, email);
            if text.is_empty() {
                FEED_NOBODY_NAMED.to_string()
            } else {
                text
            }
        }
        Ok(false) => {
            let invitee: Option<String> = sqlx::query_scalar(
                r#"SELECT "inviteeName" FROM "TeamMember"
                   WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
                   ORDER BY "createdAt" DESC LIMIT 1"#,
            )
            .bind(project_id)
            .bind(user_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
            invitee
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| FEED_INVITEE_UNNAMED.to_string())
        }
        Err(_) => FEED_NOBODY_NAMED.to_string(),
    }
}

/// Resolves people (members by name or email) and teams (by name) as the caller
/// (`findNamedPeople`).
pub async fn find_named_people(
    ctx: &ActionContext<'_>,
    names: &[String],
) -> Result<NamedPeople, DbError> {
    let asked: Vec<String> = names
        .iter()
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .collect();
    if asked.is_empty() {
        return Ok(NamedPeople::default());
    }

    let member_table = find_table("TeamMember")
        .ok_or_else(|| DbError::Database("TeamMember table missing".to_string()))?;
    let mut member_query = Map::new();
    member_query.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    member_query.insert("hasAcceptedInvitation".to_string(), Value::Bool(true));
    let members = ctx
        .service
        .find_by(
            member_table,
            member_query,
            Some(&select_map(&["_id", "userId"])),
            None,
            0,
            READ_LIMIT,
            ctx.props,
            false,
        )
        .await?
        .rows;

    let user_ids: Vec<Uuid> = members
        .iter()
        .filter_map(|row| row_uuid(row, "userId"))
        .collect::<HashSet<Uuid>>()
        .into_iter()
        .collect();

    // Load User name + email for the readable accepted members (matching SetupPlan.addMemberUsers).
    let mut users_by_id: HashMap<Uuid, (Option<String>, Option<String>)> = HashMap::new();
    if !user_ids.is_empty() {
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "email" FROM "User"
               WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
        )
        .bind(&user_ids)
        .fetch_all(ctx.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        for row in rows {
            if let Ok(id) = row.try_get::<Uuid, _>("_id") {
                let name: Option<String> = row.try_get("name").ok().flatten();
                let email: Option<String> = row.try_get("email").ok().flatten();
                users_by_id.insert(id, (name, email));
            }
        }
    }

    let team_table =
        find_table("Team").ok_or_else(|| DbError::Database("Team table missing".to_string()))?;
    let mut team_query = Map::new();
    team_query.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    let teams = ctx
        .service
        .find_by(
            team_table,
            team_query,
            Some(&select_map(&["_id", "name"])),
            None,
            0,
            READ_LIMIT,
            ctx.props,
            false,
        )
        .await?
        .rows;

    let mut found = NamedPeople::default();
    for name in asked {
        let lower = name.to_lowercase();
        let matched_user = members.iter().find_map(|member| {
            let uid = row_uuid(member, "userId")?;
            let (u_name, u_email) = users_by_id.get(&uid)?;
            let name_match = u_name
                .as_deref()
                .map(|s| s.trim().to_lowercase() == lower)
                .unwrap_or(false);
            let email_match = u_email
                .as_deref()
                .map(|s| s.trim().to_lowercase() == lower)
                .unwrap_or(false);
            (name_match || email_match).then_some((uid, u_name.clone(), u_email.clone()))
        });

        if let Some((uid, u_name, u_email)) = matched_user {
            if !found.users.iter().any(|u| u.id == uid) {
                let display = feed_person_text(
                    ctx.pool,
                    ctx.project_id,
                    uid,
                    u_name.as_deref(),
                    u_email.as_deref(),
                )
                .await;
                found.users.push(NamedPerson {
                    id: uid,
                    name: display,
                });
            }
            continue;
        }

        let matched_team = teams.iter().find_map(|team| {
            let tid = row_uuid(team, "_id")?;
            let t_name = row_str(team, "name").unwrap_or_default();
            (t_name.to_lowercase() == lower).then_some((tid, t_name))
        });

        if let Some((tid, t_name)) = matched_team {
            if !found.teams.iter().any(|t| t.id == tid) {
                found.teams.push(NamedPerson {
                    id: tid,
                    name: t_name,
                });
            }
            continue;
        }

        found.not_found.push(name);
    }

    Ok(found)
}

/// Resolves project labels by name as the caller (`DataSecurityRuleTools.findLabels`).
pub async fn find_named_labels(
    service: &PgService,
    project_id: Uuid,
    props: &InteractionProps,
    names: &[String],
) -> Result<NamedLabels, DbError> {
    let asked: Vec<String> = names
        .iter()
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .collect();
    if asked.is_empty() {
        return Ok(NamedLabels::default());
    }

    let label_table =
        find_table("Label").ok_or_else(|| DbError::Database("Label table missing".to_string()))?;
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    let rows = service
        .find_by(
            label_table,
            query,
            Some(&select_map(&["_id", "name"])),
            None,
            0,
            READ_LIMIT,
            props,
            false,
        )
        .await?
        .rows;

    let mut found = NamedLabels::default();
    for name in asked {
        let lower = name.to_lowercase();
        let matched = rows.iter().find_map(|row| {
            let id = row_uuid(row, "_id")?;
            let lname = row_str(row, "name")?;
            (lname.to_lowercase() == lower).then_some((id, lname))
        });
        if let Some((id, lname)) = matched {
            if !found.labels.iter().any(|l| l.id == id) {
                found.labels.push(NamedLabel { id, name: lname });
            }
        } else {
            found.not_found.push(name);
        }
    }

    Ok(found)
}
