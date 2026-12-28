//! Reading project members, teams and labels by name as the caller
//! (Node's `DataSecurityActionShared.findNamedPeople` and `DataSecurityRuleTools.findLabels`
//! at `9d77202ce4e`).

use super::gates::ActionContext;
use ou_db_pg::{find_table, DbError, PgRow};
use ou_model_hooks::feed::{member_name, FEED_INVITEE_UNNAMED};
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Maximum memberships, teams or labels read of those that have the names asked for
/// (`PEOPLE_READ_LIMIT` / `LABEL_READ_LIMIT`).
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

/// The ids `sql` finds in the project (`$1`) for `names` (`$2`), letter case and the spaces around
/// a name aside. The database compares them, so that a name is found however many the project has.
async fn ids_of_names(
    ctx: &ActionContext<'_>,
    sql: String,
    names: &[String],
) -> Result<Vec<String>, DbError> {
    let ids: Vec<Uuid> = sqlx::query_scalar(AssertSqlSafe(sql))
        .bind(ctx.project_id)
        .bind(names)
        .fetch_all(ctx.pool)
        .await
        .map_err(|error| DbError::Database(error.to_string()))?;
    Ok(ids.iter().map(Uuid::to_string).collect())
}

/// The project's rows of `table_name` whose `column` is one of `ids`, as far as the caller may
/// read them. It is asked for no id too, so that a caller who may read none is told so whatever
/// name they asked for.
async fn rows_the_caller_may_read(
    ctx: &ActionContext<'_>,
    table_name: &str,
    column: &str,
    ids: &[String],
    mut query: Map<String, Value>,
    columns: &[&str],
) -> Result<Vec<PgRow>, DbError> {
    let table = find_table(table_name)
        .ok_or_else(|| DbError::Database(format!("{table_name} table missing")))?;
    query.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    query.insert(
        column.to_string(),
        json!({ "_type": "Includes", "value": ids }),
    );
    let found = ctx
        .service
        .find_by(
            table,
            query,
            Some(&select_map(columns)),
            None,
            0,
            READ_LIMIT,
            ctx.props,
            false,
        )
        .await?;
    Ok(found.rows)
}

/// The project's rows of `table_name`, its teams or its labels, that have one of `names`.
async fn rows_by_name(
    ctx: &ActionContext<'_>,
    table_name: &str,
    names: &[String],
) -> Result<Vec<PgRow>, DbError> {
    let sql = format!(
        r#"SELECT "_id" FROM "{table_name}"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND lower(btrim("name")) IN (SELECT lower(asked) FROM unnest($2::text[]) AS asked)"#
    );
    let ids = ids_of_names(ctx, sql, names).await?;
    rows_the_caller_may_read(ctx, table_name, "_id", &ids, Map::new(), &["_id", "name"]).await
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

    let people_by_name = r#"SELECT DISTINCT person."_id"
        FROM "TeamMember" member
        JOIN "User" person ON person."_id" = member."userId" AND person."deletedAt" IS NULL
        CROSS JOIN LATERAL unnest($2::text[]) AS asked
        WHERE member."projectId" = $1 AND member."hasAcceptedInvitation"
          AND member."deletedAt" IS NULL
          AND lower(asked) IN (lower(btrim(person."name")), lower(btrim(person."email")))"#;
    let called_so = ids_of_names(ctx, people_by_name.to_string(), &asked).await?;
    let members = rows_the_caller_may_read(
        ctx,
        "TeamMember",
        "userId",
        &called_so,
        Map::from_iter([("hasAcceptedInvitation".to_string(), Value::Bool(true))]),
        &["_id", "userId"],
    )
    .await?;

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

    let teams = rows_by_name(ctx, "Team", &asked).await?;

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
    ctx: &ActionContext<'_>,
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

    let rows = rows_by_name(ctx, "Label", &asked).await?;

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
