//! Whoever joins a project can be paged from then on: they get what a member starts with
//! ([`crate::default_notification_settings`]), and are told which on-call policies page them now
//! ([`crate::joined_and_left`]). So does a member whose address is verified later.
//!
//! All of it is written in the transaction that makes them a member, or verifies their address:
//! whatever becomes of the server or the database a moment later, nobody is a member without it.
//! What cannot be written there keeps nobody out of the project. A job takes its place, queued in
//! that same transaction, and writes it as soon as that works ([`SET_UP_JOB`]).

use crate::default_notification_settings::{
    seed_default_notification_settings_for_user, write_defaults, Occasion,
};
use crate::joined_and_left::{joins_with, MemberJoined};
use ou_db_pg::job_with_record::JobWithRecord;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgConnection, PgPool};
use std::time::Duration;
use uuid::Uuid;

/// The job that sets a [`NewMember`] up, which is its data. It is tried again until it is done.
pub const SET_UP_JOB: &str = "OnCallDutyPolicy:SetUpWhoJoined";

/// How long the job for somebody who makes a project waits: they are set up as soon as the project
/// has its severities, without it.
const FOR_THE_REST_OF_A_NEW_PROJECT: Duration = Duration::from_secs(60);

/// A member of a project who is to have what one starts with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewMember {
    pub project_id: Uuid,
    pub user_id: Uuid,
    pub occasion: Occasion,
    /// What they hear of once they have it.
    pub joined: Vec<MemberJoined>,
}

impl NewMember {
    /// Somebody who makes a project, and is its first member.
    pub const fn creator(project_id: Uuid, user_id: Uuid) -> Self {
        Self {
            project_id,
            user_id,
            occasion: Occasion::Joined,
            joined: Vec::new(),
        }
    }

    /// Somebody who has been a member for longer, and may have been left without.
    pub fn left_without(project_id: Uuid, user_id: Uuid) -> Self {
        Self {
            occasion: Occasion::LeftWithout,
            ..Self::creator(project_id, user_id)
        }
    }

    /// Sets them up, unless they have left the project meanwhile.
    pub async fn set_up(&self, pool: &PgPool) -> Result<(), sqlx::Error> {
        let mut write = pool.begin().await?;
        // Whoever leaves now waits for this, and then takes all of it away.
        let membership: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "TeamMember"
               WHERE "projectId" = $1 AND "userId" = $2 AND "hasAcceptedInvitation" = TRUE
                 AND "deletedAt" IS NULL
               LIMIT 1 FOR SHARE"#,
        )
        .bind(self.project_id)
        .bind(self.user_id)
        .fetch_optional(&mut *write)
        .await?;
        if membership.is_some() {
            self.write_on(&mut write).await?;
        }
        write.commit().await
    }

    /// Sets up somebody who has made a project, which has its severities by now, and takes back
    /// the job that [`Self::queue_for_creator_on`] queued.
    pub async fn set_up_creator(&self, pool: &PgPool) -> Result<(), sqlx::Error> {
        seed_default_notification_settings_for_user(pool, self.project_id, self.user_id).await?;
        self.job_of_creator().take_back(pool).await
    }

    /// Queues the job for somebody who makes a project, in `conn`'s transaction, which makes them
    /// a member. It sets them up when nothing else has done so a minute later.
    pub async fn queue_for_creator_on(&self, conn: &mut PgConnection) -> Result<(), sqlx::Error> {
        self.job_of_creator().queue_until_done_on(conn).await
    }

    /// Queues the job in `conn`'s transaction.
    pub async fn queue_on(&self, conn: &mut PgConnection) -> Result<(), sqlx::Error> {
        self.job(&Uuid::new_v4().to_string(), Duration::ZERO)
            .queue_until_done_on(conn)
            .await
    }

    fn job_of_creator(&self) -> JobWithRecord {
        self.job("creator", FOR_THE_REST_OF_A_NEW_PROJECT)
    }

    fn job(&self, name: &str, held_for: Duration) -> JobWithRecord {
        let (project, user) = (self.project_id, self.user_id);
        JobWithRecord {
            queue: "Worker",
            idempotency_key: format!("{SET_UP_JOB}:{project}:{user}:{name}"),
            payload: json!({ "jobName": SET_UP_JOB, "data": self }),
            held_for,
        }
    }

    /// Sets them up in `conn`'s transaction, or queues the job there.
    async fn set_up_on(&self, conn: &mut PgConnection) -> Result<(), sqlx::Error> {
        sqlx::query("SAVEPOINT set_up").execute(&mut *conn).await?;
        let written = self.write_on(&mut *conn).await;
        if let Err(error) = &written {
            tracing::warn!(
                project_id = %self.project_id,
                user_id = %self.user_id,
                %error,
                "What a new member of a project starts with could not be written; a job does it as soon as it can."
            );
            // Fails where the connection is gone, and the membership with it.
            sqlx::query("ROLLBACK TO SAVEPOINT set_up")
                .execute(&mut *conn)
                .await?;
        }
        sqlx::query("RELEASE SAVEPOINT set_up")
            .execute(&mut *conn)
            .await?;
        match written {
            Ok(()) => Ok(()),
            Err(_) => self.queue_on(conn).await,
        }
    }

    /// Writes what they start with, and queues what they hear of.
    async fn write_on(&self, conn: &mut PgConnection) -> Result<(), sqlx::Error> {
        let (project, user) = (self.project_id, self.user_id);
        let settings = write_defaults(&mut *conn, project, user, self.occasion).await?;
        for joined in &self.joined {
            // Whoever had settings before was told as they joined.
            if settings > 0 || !joined.is_late {
                joined.queue_on(&mut *conn).await?;
            }
        }
        Ok(())
    }
}

/// Sets `user` up, who accepted the invitations `memberships` to `project` in `conn`'s
/// transaction. When these are their first there, they are told once which policies page them.
pub async fn accepted_invitations_on(
    conn: &mut PgConnection,
    project: Uuid,
    user: Uuid,
    memberships: &[Uuid],
) -> Result<(), sqlx::Error> {
    if memberships.is_empty() {
        return Ok(());
    }
    let joins = joins_with(&mut *conn, project, user, memberships).await?;
    let member = NewMember {
        project_id: project,
        user_id: user,
        occasion: occasion_of(joins),
        joined: Vec::from_iter(joins.then(|| MemberJoined::project(project, user))),
    };
    member.set_up_on(conn).await
}

/// Sets `user` up, who was put in teams of `project` with `memberships` in `conn`'s transaction,
/// without an invitation. They are told once which policies page them when they join the project
/// with these, and of each team when they were in it before.
pub async fn put_in_teams_on(
    conn: &mut PgConnection,
    project: Uuid,
    user: Uuid,
    memberships: &[Uuid],
) -> Result<(), sqlx::Error> {
    if memberships.is_empty() {
        return Ok(());
    }
    let joins = joins_with(&mut *conn, project, user, memberships).await?;
    let joins_at_once = joins
        && match memberships {
            // The teams they are put in after this one each have news of their own.
            [_] => is_invited_to(&mut *conn, project, user).await?,
            _ => true,
        };
    let joined = if joins_at_once {
        vec![MemberJoined::project(project, user)]
    } else {
        let with = |membership: &Uuid| MemberJoined::team(project, user, *membership);
        memberships.iter().map(with).collect()
    };
    let member = NewMember {
        project_id: project,
        user_id: user,
        occasion: occasion_of(joins),
        joined,
    };
    member.set_up_on(conn).await
}

/// What a new membership is to whoever `joins` the project with it, or has been in it before.
const fn occasion_of(joins: bool) -> Occasion {
    if joins {
        Occasion::Joined
    } else {
        Occasion::LeftWithout
    }
}

/// Whether `user` has an invitation to `project` left: they accept it with whatever puts them in
/// the project.
async fn is_invited_to(
    conn: &mut PgConnection,
    project: Uuid,
    user: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "TeamMember"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
                 AND COALESCE("hasAcceptedInvitation", FALSE) = FALSE)"#,
    )
    .bind(project)
    .bind(user)
    .fetch_one(conn)
    .await
}

/// Sets `user` up, whose account has a newly verified address in `conn`'s transaction, in every
/// project they are a member of. A project where that cannot be written gets the job, and the
/// others go on.
pub async fn verified_address_on(conn: &mut PgConnection, user: Uuid) -> Result<(), sqlx::Error> {
    let projects: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "projectId" FROM "TeamMember"
           WHERE "userId" = $1 AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL
           ORDER BY "projectId""#,
    )
    .bind(user)
    .fetch_all(&mut *conn)
    .await?;
    for project in projects {
        let member = NewMember {
            project_id: project,
            user_id: user,
            occasion: Occasion::AddressVerified,
            joined: vec![MemberJoined {
                is_late: true,
                ..MemberJoined::project(project, user)
            }],
        };
        member.set_up_on(&mut *conn).await?;
    }
    Ok(())
}
