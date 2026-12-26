//! A project has one connection to each chat tool. Connecting makes it, and connecting again gives
//! the one that is there its new token, also when two people press Connect at the same moment.

use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_notifications::workspace_refusal::workspace_display_name;
use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

/// What a project is connected to a chat tool with.
#[derive(Clone, Copy)]
pub(crate) struct NewConnection<'a> {
    /// What the connection is kept under: the workspace, organization, team or server.
    pub(crate) workspace_project_id: &'a str,
    /// Another one the project may be connected to now, which this one takes the place of.
    pub(crate) replaces: Option<&'a str>,
    pub(crate) encrypted_token: &'a str,
    pub(crate) expires_at: Option<DateTime<Utc>>,
    pub(crate) misc_data: &'a Value,
}

/// The connection a project has.
pub(crate) struct StoredConnection {
    id: Uuid,
    workspace_project_id: String,
    /// Its token, encrypted as it is stored.
    pub(crate) auth_token: String,
    pub(crate) misc_data: Value,
}

impl StoredConnection {
    /// What it is kept under; none for only blanks.
    pub(crate) fn kept_under(&self) -> Option<&str> {
        Some(self.workspace_project_id.as_str()).filter(|id| !id.trim().is_empty())
    }
}

/// Why a connection was not kept.
#[derive(Debug, thiserror::Error)]
pub(crate) enum NotKept {
    /// The project is connected to another workspace of the chat tool that is named here. Its
    /// notification rules and its members' accounts belong to that one, so it is not moved.
    #[error("This OneUptime project is already connected to a different {0} workspace. Disconnect the existing {0} connection in Project Settings before connecting a new one.")]
    AnotherWorkspace(&'static str),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// A project being connected to a chat tool: whoever connects it to the same tool meanwhile waits
/// until this is kept or dropped. Nothing changes before [`Connecting::keep`].
pub(crate) struct Connecting {
    transaction: Transaction<'static, Postgres>,
    project_id: Uuid,
    tool: WorkspaceType,
    stored: Option<StoredConnection>,
}

impl Connecting {
    /// Waits for its turn and reads the connection the project has.
    pub(crate) async fn begin(
        pool: &PgPool,
        project_id: Uuid,
        tool: WorkspaceType,
    ) -> Result<Self, sqlx::Error> {
        let mut transaction = pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!(
                "workspace-connection:{}:{project_id}",
                tool.as_str()
            ))
            .execute(&mut *transaction)
            .await?;
        // Held, so that it is not disconnected before it has its new token.
        let stored: Option<(Uuid, String, String, Value)> = sqlx::query_as(
            r#"SELECT "_id", "workspaceProjectId", "authToken", "miscData"
               FROM "WorkspaceProjectAuthToken"
               WHERE "projectId" = $1 AND "workspaceType" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 1
               FOR UPDATE"#,
        )
        .bind(project_id)
        .bind(tool.as_str())
        .fetch_optional(&mut *transaction)
        .await?;
        Ok(Self {
            transaction,
            project_id,
            tool,
            stored: stored.map(|(id, workspace_project_id, auth_token, misc_data)| {
                StoredConnection {
                    id,
                    workspace_project_id,
                    auth_token,
                    misc_data,
                }
            }),
        })
    }

    /// The connection the project has; none when it has none.
    pub(crate) fn stored(&self) -> Option<&StoredConnection> {
        self.stored.as_ref()
    }

    /// Keeps `new` as the project's one connection, with what the chat tool refused before
    /// forgotten; or refuses it, when the project is connected to another workspace.
    pub(crate) async fn keep(self, new: &NewConnection<'_>) -> Result<(), NotKept> {
        let Self {
            mut transaction,
            project_id,
            tool,
            stored,
        } = self;
        if let Some(stored) = stored {
            let kept_under = new.workspace_project_id;
            if let Some(connected_to) = stored
                .kept_under()
                .filter(|id| *id != kept_under && Some(*id) != new.replaces)
            {
                let name = workspace_display_name(tool);
                tracing::error!(
                    %project_id,
                    "Refusing to repoint {name} for project {project_id} from workspace {connected_to} to {kept_under}."
                );
                return Err(NotKept::AnotherWorkspace(name));
            }
            sqlx::query(
                r#"UPDATE "WorkspaceProjectAuthToken"
                   SET "authToken" = $2, "authTokenExpiresAt" = $3, "workspaceProjectId" = $4,
                       "miscData" = $5, "brokenSince" = NULL, "brokenReason" = NULL,
                       "updatedAt" = NOW(), "version" = "version" + 1
                   WHERE "_id" = $1"#,
            )
            .bind(stored.id)
            .bind(new.encrypted_token)
            .bind(new.expires_at)
            .bind(kept_under)
            .bind(new.misc_data)
            .execute(&mut *transaction)
            .await?;
        } else {
            sqlx::query(
                r#"INSERT INTO "WorkspaceProjectAuthToken" (
                       "_id", "createdAt", "updatedAt", "version", "projectId", "workspaceType",
                       "workspaceProjectId", "authToken", "authTokenExpiresAt", "miscData",
                       "createdByActorType"
                   ) VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, $6, $7, 'System')"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(tool.as_str())
            .bind(new.workspace_project_id)
            .bind(new.encrypted_token)
            .bind(new.expires_at)
            .bind(new.misc_data)
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;
        Ok(())
    }
}

/// Keeps `new` as the project's one connection to `tool`, as [`Connecting::keep`] does.
pub(crate) async fn keep_connection(
    pool: &PgPool,
    project_id: Uuid,
    tool: WorkspaceType,
    new: &NewConnection<'_>,
) -> Result<(), NotKept> {
    Connecting::begin(pool, project_id, tool)
        .await?
        .keep(new)
        .await
}
