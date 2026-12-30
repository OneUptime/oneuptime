//! Owners a person approved, added and taken back (Node's
//! `Server/Utils/AI/DataSecurity/Owners/DataStoreOwnerWrites.ts` and
//! `Actions/StoreOwnerChanges.ts` at `9d77202ce4e`).
//!
//! An owner OneUptime AI proposed is added as the person who approved it - their own permission
//! to add a store's owners, so a refusal is theirs - and told as any owner is (`isOwnerNotified`
//! starts false, so the owner-added job tells them). What one approval adds is made whole or not
//! at all: a person who has left the project, or a team that is not one of its teams, refuses the
//! approval in words, and a refusal part way takes back what was added before it. An owner the
//! store has already is no change, and is never taken back by Undo. Every row added is recorded
//! ([`OwnerRow`]), so Undo removes exactly those - never an owner someone added by hand.
//!
//! Approving owners takes what adding them on a store's Owners page takes, and undoing them what
//! removing them takes; each refusal names the permission to ask for.

use super::proposal::{read_owner_ref, NamedOwner, OwnerKind, OwnerRef, MAX_PROPOSED_OWNERS};
use crate::caller_guard::caller_holds_any;
use ou_database_agent::js::is_js_uuid;
use ou_db_pg::project_people::known_among;
use ou_db_pg::{find_table, DbError, DeleteBy, InteractionProps, PgService};
use ou_model_hooks::feed::{member_name, pending_invitee_name, FEED_INVITEE_UNNAMED};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use uuid::Uuid;

/// `FEED_NOBODY_NAMED`: a person whose name cannot be read.
const NOBODY_NAMED: &str = "Somebody";

/// One owner a change added, as its proposal's result keeps it (`DataStoreOwnerRow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerRow {
    /// The store.
    pub data_store_id: String,
    /// A person or a team.
    pub kind: OwnerKind,
    /// Who.
    pub owner_id: String,
    /// The owner row it made.
    pub row_id: String,
}

impl OwnerRow {
    /// The row as a result keeps it.
    pub fn to_json(&self) -> Value {
        json!({
            "dataStoreId": self.data_store_id,
            "kind": self.kind.as_str(),
            "ownerId": self.owner_id,
            "rowId": self.row_id,
        })
    }
}

/// `readDataStoreOwnerRows`: the rows a result keeps, read defensively.
pub fn read_owner_rows(value: Option<&Value>) -> Vec<OwnerRow> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let text = |key: &str| item.get(key).and_then(Value::as_str);
                    let kind = OwnerKind::parse(text("kind")?)?;
                    let (data_store_id, owner_id, row_id) =
                        (text("dataStoreId")?, text("ownerId")?, text("rowId")?);
                    (is_js_uuid(row_id) && is_js_uuid(data_store_id)).then(|| OwnerRow {
                        data_store_id: data_store_id.to_string(),
                        kind,
                        owner_id: owner_id.to_string(),
                        row_id: row_id.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The table of a kind of owner.
const fn owner_table(kind: OwnerKind) -> &'static str {
    match kind {
        OwnerKind::User => "DataStoreOwnerUser",
        OwnerKind::Team => "DataStoreOwnerTeam",
    }
}

/// What a refusal calls a kind of owner, and the permissions it names (`OWNER_PERMISSIONS`).
const fn owner_words(kind: OwnerKind) -> (&'static str, &'static str, &'static str) {
    match kind {
        OwnerKind::User => (
            "people",
            "Create Data Store User Owner",
            "Delete Data Store User Owner",
        ),
        OwnerKind::Team => (
            "teams",
            "Create Data Store Team Owner",
            "Delete Data Store Team Owner",
        ),
    }
}

/// `holdsAnyOf`: OneUptime, a master admin, or a caller who holds one of `permissions`.
pub fn holds_any_of(props: &InteractionProps, permissions: &[&str]) -> bool {
    props.is_root || props.is_master_admin || caller_holds_any(props, permissions)
}

/// `kindsOf`: the kinds among these owners, teams first.
fn kinds_of(kinds: &[OwnerKind]) -> Vec<OwnerKind> {
    [OwnerKind::Team, OwnerKind::User]
        .into_iter()
        .filter(|kind| kinds.contains(kind))
        .collect()
}

/// `getAddOwnersRefusal`: why this person may not add these owners, or none.
pub fn add_owners_refusal(props: &InteractionProps, kinds: &[OwnerKind]) -> Option<String> {
    kinds_of(kinds).into_iter().find_map(|kind| {
        let permissions = find_table(owner_table(kind)).map_or(&[][..], |table| table.create_permissions());
        let (what, create, _) = owner_words(kind);
        (!holds_any_of(props, permissions)).then(|| {
            format!("Approving this adds {what} as owners of data stores, and you do not have permission to add them. Ask a Project Owner or Project Admin, or for {create}.")
        })
    })
}

/// `getRemoveOwnersRefusal`: why this person may not remove the owners a change added, or none.
pub fn remove_owners_refusal(props: &InteractionProps, rows: &[OwnerRow]) -> Option<String> {
    let kinds: Vec<OwnerKind> = rows.iter().map(|row| row.kind).collect();
    kinds_of(&kinds).into_iter().find_map(|kind| {
        let permissions = find_table(owner_table(kind)).map_or(&[][..], |table| table.delete_permissions());
        let (what, _, delete) = owner_words(kind);
        (!holds_any_of(props, permissions)).then(|| {
            format!("Undoing this removes {what} as owners of data stores, and you do not have permission to remove them. Ask a Project Owner or Project Admin, or for {delete}.")
        })
    })
}

/// `readOwnerChanges`: the owners a person picked instead of the proposed ones -
/// `{"owners": [{"kind": "Team", "id": "..."}]}`, at least one, each once, at most
/// [`MAX_PROPOSED_OWNERS`]. A refusal is in the person's words.
pub fn read_owner_changes(changes: &Value) -> Result<Vec<OwnerRef>, String> {
    let items = changes
        .get("owners")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut owners: Vec<OwnerRef> = Vec::new();
    for item in &items {
        let Some(owner) = read_owner_ref(item).filter(|owner| is_js_uuid(&owner.id)) else {
            return Err("An owner you picked is no person or team, so nothing was done. Pick the owners again.".to_string());
        };
        if !owners.iter().any(|known| known.is(owner.kind, &owner.id)) {
            owners.push(OwnerRef {
                kind: owner.kind,
                id: owner.id.to_lowercase(),
            });
        }
    }
    if owners.is_empty() {
        return Err("Pick at least one owner, or dismiss the proposal instead.".to_string());
    }
    if owners.len() > MAX_PROPOSED_OWNERS {
        return Err(format!(
            "Pick at most {MAX_PROPOSED_OWNERS} owners at once, so nothing was done."
        ));
    }
    Ok(owners)
}

/// `nameOwners`: the owners with their names - a team by its own, a person as every line names
/// people: someone only invited by the name typed with their invitation, a member by their name,
/// else the part of their address before the "@". Never an address; a person who is gone, or whom
/// the project does not know, has no name.
pub async fn name_owners(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    owners: &[OwnerRef],
) -> Result<Vec<NamedOwner>, sqlx::Error> {
    let people: Vec<Uuid> = owners
        .iter()
        .filter(|owner| owner.kind == OwnerKind::User)
        .filter_map(|owner| Uuid::parse_str(&owner.id).ok())
        .collect();
    let known = known_among(pool, project_id, &people).await?;
    let mut named: Vec<NamedOwner> = Vec::new();
    for owner in owners {
        let id = Uuid::parse_str(&owner.id).unwrap_or_default();
        let name = match owner.kind {
            OwnerKind::Team => sqlx::query_scalar::<_, Option<String>>(
                r#"SELECT "name" FROM "Team" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(id)
            .bind(project_id)
            .fetch_optional(pool)
            .await?
            .flatten()
            .unwrap_or_default(),
            OwnerKind::User if !known.contains(&id) => String::new(),
            OwnerKind::User => {
                let user: Option<(Option<String>, Option<String>)> = sqlx::query_as(
                    r#"SELECT "name", "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(id)
                .fetch_optional(pool)
                .await?;
                match user {
                    None => String::new(),
                    Some((name, email)) => person_name(service, project_id, id, name, email).await,
                }
            }
        };
        named.push(NamedOwner {
            owner: owner.clone(),
            name,
        });
    }
    Ok(named)
}

/// `FeedPersonName.readNames` of one person.
async fn person_name(
    service: &PgService,
    project_id: Uuid,
    user_id: Uuid,
    name: Option<String>,
    email: Option<String>,
) -> String {
    match pending_invitee_name(service, &user_id.to_string(), &project_id.to_string()).await {
        Ok(Some(invited)) => {
            let name = ou_model_hooks::feed::display_name(invited.as_deref());
            if name.is_empty() {
                FEED_INVITEE_UNNAMED.to_string()
            } else {
                name
            }
        }
        Ok(None) => {
            let name = member_name(name.as_deref(), email.as_deref());
            if name.is_empty() {
                NOBODY_NAMED.to_string()
            } else {
                name
            }
        }
        Err(error) => {
            tracing::error!("DataSecurity owners: could not read whether a person is only invited to project {project_id}: {error}");
            NOBODY_NAMED.to_string()
        }
    }
}

/// `getOwnersRefusal`: why these owners cannot be added in this project, in words, or none -
/// every person a member who accepted their invitation, every team one of the project's teams.
pub async fn owners_refusal(
    pool: &PgPool,
    project_id: Uuid,
    owners: &[NamedOwner],
) -> Result<Option<String>, sqlx::Error> {
    for named in owners {
        let Some(id) = Some(named.owner.id.as_str())
            .filter(|id| is_js_uuid(id))
            .and_then(|id| Uuid::parse_str(id).ok())
        else {
            return Ok(Some(
                "An owner this would add is no person or team of this project, so nothing was done.".to_string(),
            ));
        };
        let name = Some(named.name.as_str()).filter(|name| !name.is_empty());
        match named.owner.kind {
            OwnerKind::User => {
                let members: i64 = sqlx::query_scalar(
                    r#"SELECT COUNT(*) FROM "TeamMember"
                       WHERE "projectId" = $1 AND "userId" = $2 AND "hasAcceptedInvitation" = true
                         AND "deletedAt" IS NULL"#,
                )
                .bind(project_id)
                .bind(id)
                .fetch_one(pool)
                .await?;
                if members == 0 {
                    return Ok(Some(format!(
                        "{} is no longer a member of this project, so nothing was done. Pick another owner.",
                        name.unwrap_or("A person this would add")
                    )));
                }
            }
            OwnerKind::Team => {
                let teams: i64 = sqlx::query_scalar(
                    r#"SELECT COUNT(*) FROM "Team" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(id)
                .bind(project_id)
                .fetch_one(pool)
                .await?;
                if teams == 0 {
                    return Ok(Some(format!(
                        "{} is no longer a team of this project, so nothing was done. Pick another owner.",
                        name.unwrap_or("A team this would add")
                    )));
                }
            }
        }
    }
    Ok(None)
}

/// `getExistingOwnerKeys`: the owners a store has, by kind and id.
async fn existing_owner_keys(
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Uuid,
) -> Result<HashSet<String>, sqlx::Error> {
    let rows: Vec<(String, Option<Uuid>)> = sqlx::query_as(
        r#"(SELECT 'User' AS "kind", "userId" AS "ownerId" FROM "DataStoreOwnerUser"
            WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "deletedAt" IS NULL LIMIT 500)
           UNION ALL
           (SELECT 'Team', "teamId" FROM "DataStoreOwnerTeam"
            WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "deletedAt" IS NULL LIMIT 500)"#,
    )
    .bind(project_id)
    .bind(data_store_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(kind, owner)| {
            format!(
                "{kind}:{}",
                owner
                    .map(|id| id.to_string().to_lowercase())
                    .unwrap_or_default()
            )
        })
        .collect())
}

fn db(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

/// `addOwners`: adds the owners the store does not have yet, as the person, each told as any
/// owner is. All or nothing: a refusal part way takes back what was added before it.
pub async fn add_owners(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Uuid,
    owners: &[OwnerRef],
    props: &InteractionProps,
) -> Result<Vec<OwnerRow>, DbError> {
    let mut existing = existing_owner_keys(pool, project_id, data_store_id)
        .await
        .map_err(db)?;
    let mut added: Vec<OwnerRow> = Vec::new();
    for owner in owners {
        let key = format!("{}:{}", owner.kind.as_str(), owner.id.to_lowercase());
        if !existing.insert(key) {
            continue;
        }
        let (table_name, column) = match owner.kind {
            OwnerKind::User => ("DataStoreOwnerUser", "userId"),
            OwnerKind::Team => ("DataStoreOwnerTeam", "teamId"),
        };
        let made = async {
            let table = find_table(table_name).ok_or_else(|| {
                DbError::Database(format!("the schema has no table {table_name}"))
            })?;
            let row = Map::from_iter([
                ("projectId".to_string(), json!(project_id.to_string())),
                ("dataStoreId".to_string(), json!(data_store_id.to_string())),
                (column.to_string(), json!(owner.id)),
            ]);
            service.create(table, row, props, Vec::new()).await
        }
        .await;
        match made {
            Ok(created) => {
                let row_id = created
                    .record
                    .get("_id")
                    .and_then(ou_db_pg::relation_id::read)
                    .unwrap_or_default();
                added.push(OwnerRow {
                    data_store_id: data_store_id.to_string(),
                    kind: owner.kind,
                    owner_id: owner.id.clone(),
                    row_id,
                });
            }
            Err(error) => {
                remove_owners_as_one_uptime(service, project_id, &added).await;
                return Err(error);
            }
        }
    }
    Ok(added)
}

/// `removeOwners`: removes the rows a change added, as the person - a row someone removed since
/// is already gone, and is no failure. How many it removed.
pub async fn remove_owners(
    service: &PgService,
    project_id: Uuid,
    rows: &[OwnerRow],
    props: &InteractionProps,
) -> Result<u64, DbError> {
    let mut removed = 0;
    for kind in [OwnerKind::User, OwnerKind::Team] {
        let ids: Vec<String> = rows
            .iter()
            .filter(|row| row.kind == kind)
            .map(|row| row.row_id.clone())
            .collect();
        if ids.is_empty() {
            continue;
        }
        let table = find_table(owner_table(kind)).ok_or_else(|| {
            DbError::Database(format!("the schema has no table {}", owner_table(kind)))
        })?;
        let mut delete = DeleteBy::new(
            Map::from_iter([
                ("projectId".to_string(), json!(project_id.to_string())),
                (
                    "_id".to_string(),
                    json!({ "_type": "Includes", "value": ids }),
                ),
            ]),
            props.clone(),
        );
        delete.limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
        removed += service.delete_by(table, delete).await?;
    }
    Ok(removed)
}

/// `removeOwnersAsOneUptime`: what a change that failed part way added, taken back as OneUptime.
/// Never fails: what could not be taken back is logged.
pub async fn remove_owners_as_one_uptime(service: &PgService, project_id: Uuid, rows: &[OwnerRow]) {
    if rows.is_empty() {
        return;
    }
    if let Err(error) = remove_owners(service, project_id, rows, &InteractionProps::root()).await {
        tracing::error!(
            "DataSecurity owners: could not take back {} owners after a change failed: {error}",
            rows.len()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_read_back_only_as_written() {
        let store = Uuid::from_u128(1).to_string();
        let row = Uuid::from_u128(2).to_string();
        let rows = read_owner_rows(Some(&json!([
            { "dataStoreId": store, "kind": "Team", "ownerId": "t1", "rowId": row },
            { "dataStoreId": store, "kind": "Robot", "ownerId": "t1", "rowId": row },
            { "dataStoreId": "not an id", "kind": "User", "ownerId": "u1", "rowId": row },
            "not a row"
        ])));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, OwnerKind::Team);
        assert_eq!(
            read_owner_rows(Some(&Value::Array(vec![rows[0].to_json()]))),
            rows
        );
        assert!(read_owner_rows(None).is_empty());
    }

    #[test]
    fn the_owners_a_person_picks_are_each_once_at_least_one_and_at_most_five() {
        let id = |n: u128| Uuid::from_u128(n).to_string().to_uppercase();
        let picked = read_owner_changes(&json!({ "owners": [
            { "kind": "Team", "id": id(1) }, { "kind": "Team", "id": id(1).to_lowercase() },
            { "kind": "User", "id": id(2) }
        ] }));
        assert_eq!(
            picked.map(|owners| owners.len()),
            Ok(2),
            "the same team twice is one owner"
        );
        assert_eq!(
            read_owner_changes(&json!({ "owners": [] })),
            Err("Pick at least one owner, or dismiss the proposal instead.".to_string())
        );
        assert!(
            read_owner_changes(&json!({ "owners": [{ "kind": "Team", "id": "nope" }] })).is_err()
        );
        let six: Vec<Value> = (1..=6)
            .map(|n| json!({ "kind": "User", "id": id(n) }))
            .collect();
        assert_eq!(
            read_owner_changes(&json!({ "owners": six })),
            Err("Pick at most 5 owners at once, so nothing was done.".to_string())
        );
    }

    #[test]
    fn a_refusal_names_the_permission_to_ask_for() {
        // Signed in to the project, with no grant to add or remove owners.
        let nobody = InteractionProps::for_user(
            Uuid::from_u128(9).to_string(),
            Some(Uuid::from_u128(8).to_string()),
        );
        assert_eq!(
            add_owners_refusal(&nobody, &[OwnerKind::User, OwnerKind::Team]).as_deref(),
            Some("Approving this adds teams as owners of data stores, and you do not have permission to add them. Ask a Project Owner or Project Admin, or for Create Data Store Team Owner.")
        );
        let row = OwnerRow {
            data_store_id: Uuid::from_u128(1).to_string(),
            kind: OwnerKind::User,
            owner_id: "u1".to_string(),
            row_id: Uuid::from_u128(2).to_string(),
        };
        assert!(remove_owners_refusal(&nobody, std::slice::from_ref(&row))
            .is_some_and(|refusal| refusal.ends_with("or for Delete Data Store User Owner.")));
        assert_eq!(
            add_owners_refusal(&InteractionProps::root(), &[OwnerKind::User]),
            None
        );
        assert_eq!(
            remove_owners_refusal(&InteractionProps::root(), &[row]),
            None
        );
    }
}
