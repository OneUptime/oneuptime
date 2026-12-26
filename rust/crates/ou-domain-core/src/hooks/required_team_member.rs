//! The teams that have to keep a member who joined them (`Team.shouldHaveAtLeastOneMember`).

use super::TEAM_MEMBER_ONE_MEMBER_REQUIRED_MESSAGE;
use async_trait::async_trait;
use ou_db_pg::reads_with_delete::ReadsWithDelete;
use ou_db_pg::{DbError, PostgresErrorTranslator};
use sqlx::PgConnection;
use uuid::Uuid;

/// The teams a delete takes members out of who had joined them. Whether one that has to keep a
/// member still has one is asked in the delete's transaction, where another delete of the team's
/// members waits: of its last two, removed at the same moment, one stays.
#[derive(Debug)]
pub(super) struct KeptTeamMember {
    teams: Vec<Uuid>,
}

impl KeptTeamMember {
    pub(super) fn of(teams: impl IntoIterator<Item = Uuid>) -> Self {
        Self {
            teams: teams.into_iter().collect(),
        }
    }
}

fn read_error(error: sqlx::Error) -> DbError {
    PostgresErrorTranslator::translate_sqlx(&error, Some("Team"))
}

#[async_trait]
impl ReadsWithDelete for KeptTeamMember {
    async fn before(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        // Always in one order, so that no two deletes wait for each other in a circle.
        sqlx::query(
            r#"SELECT 1 FROM "Team"
                WHERE "_id" = ANY($1) AND "shouldHaveAtLeastOneMember"
                ORDER BY "_id" FOR NO KEY UPDATE"#,
        )
        .bind(&self.teams)
        .execute(connection)
        .await
        .map_err(read_error)?;
        Ok(())
    }

    async fn after(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        let is_one_left_without: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (
                 SELECT 1 FROM "Team" team
                  WHERE team."_id" = ANY($1) AND team."shouldHaveAtLeastOneMember"
                    AND team."deletedAt" IS NULL
                    AND NOT EXISTS (
                      SELECT 1 FROM "TeamMember" member
                       WHERE member."teamId" = team."_id" AND member."hasAcceptedInvitation"
                         AND member."deletedAt" IS NULL))"#,
        )
        .bind(&self.teams)
        .fetch_one(connection)
        .await
        .map_err(read_error)?;
        if is_one_left_without {
            return Err(DbError::BadData(
                TEAM_MEMBER_ONE_MEMBER_REQUIRED_MESSAGE.to_string(),
            ));
        }
        Ok(())
    }
}
