//! How many people a project has room for, decided with the `INSERT` of a membership (Node's
//! `TeamMemberService.getCreateLimit`): the seats of its plan, and the Free plan's one person.
//!
//! Everybody with a membership counts once, an invitation not accepted yet included. So
//! somebody who is counted already joins another team whatever the count.
//!
//! Every way into a project is held to it: an invitation, SCIM and an import through the hook of
//! memberships, a first single sign-on through its own transaction.

use crate::hooks::create_limit::{project_lock_key, CreateLimit};
use crate::hooks::{CreateBy, HookContext};
use crate::props::DbError;
use crate::service::PostgresErrorTranslator;
use async_trait::async_trait;
use sqlx::PgConnection;
use std::sync::Arc;
use uuid::Uuid;

/// How many distinct people a Free plan project may hold (`ALLOWED_PEOPLE_IN_FREE_PLAN`).
const ALLOWED_PEOPLE_IN_FREE_PLAN: i64 = 1;

/// Refusal when a project reaches its configured `seatLimit` (`Errors.TeamMemberService.LIMIT_REACHED`).
pub const TEAM_MEMBER_LIMIT_REACHED_MESSAGE: &str = "You have reached the user limit. You cannot invite any more users to this project. Please contact billing@oneuptime.com to increase your user limit.";

/// Refusal when a Free plan project tries to invite more than one person
/// (`Errors.TeamMemberService.LIMIT_REACHED_FOR_FREE_PLAN`).
pub const TEAM_MEMBER_LIMIT_REACHED_FOR_FREE_PLAN_MESSAGE: &str = "You have reached the user limit for the free plan. To invite more people, change the plan to Growth in Project Settings > Billing and Invoices > Billing.";

/// The people a project may have, asked for one who joins it.
#[derive(Debug, Clone)]
pub struct ProjectPeopleLimit {
    lock_key: String,
    project_id: Uuid,
    person: Option<Uuid>,
    seats: Option<i64>,
    is_held_to_free_plan: bool,
}

impl ProjectPeopleLimit {
    /// The limit of the project `project_id` for `person`, who has no account yet when none is
    /// given: `seat_limit` people (none, or 0, for any number), and the Free plan's one when the
    /// membership `is_held_to_free_plan`. None when it is held to neither.
    pub fn new(
        project_id: Uuid,
        person: Option<Uuid>,
        seat_limit: Option<i64>,
        is_held_to_free_plan: bool,
    ) -> Option<Self> {
        let seats = seat_limit.filter(|&seats| seats > 0);
        (seats.is_some() || is_held_to_free_plan).then(|| Self {
            lock_key: project_lock_key("seats", project_id),
            project_id,
            person,
            seats,
            is_held_to_free_plan,
        })
    }

    /// Holds `create_by` to it: refused now when there is no room, before an account is made for
    /// an invited person or anybody is written to, and asked again with its `INSERT`.
    pub async fn hold(self, ctx: HookContext<'_>, create_by: &mut CreateBy) -> Result<(), DbError> {
        if let Some(pool) = ctx.service.primary_pool() {
            let mut connection = pool.acquire().await.map_err(|error| read_error(&error))?;
            self.check(&mut connection).await?;
        }
        create_by.limits.push(Arc::new(self));
        Ok(())
    }

    /// Whether `error` is its refusal, rather than something that went wrong
    /// (`PeopleLimitRefusal.isRefusal`).
    pub fn is_refusal(error: &DbError) -> bool {
        matches!(error, DbError::BadData(why) if why == TEAM_MEMBER_LIMIT_REACHED_MESSAGE
            || why == TEAM_MEMBER_LIMIT_REACHED_FOR_FREE_PLAN_MESSAGE)
    }
}

#[async_trait]
impl CreateLimit for ProjectPeopleLimit {
    fn lock_key(&self) -> &str {
        &self.lock_key
    }

    async fn check(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        let (people, is_counted): (i64, bool) = sqlx::query_as(
            r#"SELECT count(DISTINCT "userId"), COALESCE(bool_or("userId" = $2), false)
               FROM "TeamMember" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(self.project_id)
        .bind(self.person)
        .fetch_one(connection)
        .await
        .map_err(|error| read_error(&error))?;
        let refusal = if is_counted {
            None
        } else if self.seats.is_some_and(|seats| people >= seats) {
            Some(TEAM_MEMBER_LIMIT_REACHED_MESSAGE)
        } else if self.is_held_to_free_plan && people >= ALLOWED_PEOPLE_IN_FREE_PLAN {
            Some(TEAM_MEMBER_LIMIT_REACHED_FOR_FREE_PLAN_MESSAGE)
        } else {
            None
        };
        refusal.map_or(Ok(()), |why| Err(DbError::BadData(why.to_string())))
    }
}

fn read_error(error: &sqlx::Error) -> DbError {
    PostgresErrorTranslator::translate_sqlx(error, Some("TeamMember"))
}
