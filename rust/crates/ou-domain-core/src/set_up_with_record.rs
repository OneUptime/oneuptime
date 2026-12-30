//! What goes with a membership, or with an account's verified address, in the transaction that
//! writes it: whoever is a member of a project by it can be paged there
//! ([`ou_auth::member_set_up`]).

use async_trait::async_trait;
use ou_auth::member_set_up::{
    accepted_invitations_on, put_in_teams_on, verified_address_on, NewMember,
};
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::{DbError, PgRow};
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

fn id_in(row: &PgRow, column: &str) -> Option<Uuid> {
    let id = row.get(column).and_then(ou_db_pg::relation_id::read)?;
    Uuid::parse_str(id.trim()).ok()
}

fn is_set(row: &PgRow, column: &str) -> bool {
    row.get(column) == Some(&Value::Bool(true))
}

fn database_error(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

/// Sets up whoever is a member of a project by a `TeamMember` that is accepted now.
#[derive(Debug, Default)]
pub(crate) struct MembershipSetUp {
    /// The invitations that are accepted in the same write: somebody who accepts two of a project
    /// at once joins it with both.
    pub(crate) invitations: Vec<Uuid>,
}

#[async_trait]
impl WritesWithRecord for MembershipSetUp {
    fn columns(&self) -> &'static [&'static str] {
        &["_id", "projectId", "userId", "hasAcceptedInvitation"]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        before: &PgRow,
        after: &PgRow,
    ) -> Result<(), DbError> {
        let becomes_member =
            is_set(after, "hasAcceptedInvitation") && !is_set(before, "hasAcceptedInvitation");
        let (true, Some(membership), Some(project), Some(user)) = (
            becomes_member,
            id_in(after, "_id"),
            id_in(after, "projectId"),
            id_in(after, "userId"),
        ) else {
            return Ok(());
        };
        let set_up = if before.is_empty() {
            put_in_teams_on(connection, project, user, &[membership]).await
        } else {
            accepted_invitations_on(connection, project, user, &self.invitations).await
        };
        set_up.map_err(database_error)
    }
}

/// Queues the job that sets up somebody who makes a project, with their membership: a page can
/// reach them only once the project has its severities ([`NewMember::set_up_creator`]).
#[derive(Debug)]
pub(crate) struct CreatorSetUp(pub(crate) NewMember);

#[async_trait]
impl WritesWithRecord for CreatorSetUp {
    fn columns(&self) -> &'static [&'static str] {
        &["_id"]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        _before: &PgRow,
        _after: &PgRow,
    ) -> Result<(), DbError> {
        self.0
            .queue_for_creator_on(connection)
            .await
            .map_err(database_error)
    }
}

/// Sets up the owner of a `User` whose address is verified now, in the projects they are in.
#[derive(Debug)]
pub(crate) struct VerifiedAddressSetUp;

#[async_trait]
impl WritesWithRecord for VerifiedAddressSetUp {
    fn columns(&self) -> &'static [&'static str] {
        &["_id", "email", "isEmailVerified"]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        before: &PgRow,
        after: &PgRow,
    ) -> Result<(), DbError> {
        let had_it = is_set(before, "isEmailVerified") && before.get("email") == after.get("email");
        match id_in(after, "_id") {
            Some(user) if is_set(after, "isEmailVerified") && !had_it => {
                verified_address_on(connection, user)
                    .await
                    .map_err(database_error)
            }
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creator_set_up_reads_only_id_column() {
        let setup = CreatorSetUp(NewMember::creator(Uuid::new_v4(), Uuid::new_v4()));
        assert_eq!(setup.columns(), &["_id"]);
    }
}
