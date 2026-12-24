//! Who owns a network device: the incidents and alerts of the monitor that watches it are theirs
//! too (`getOwnerUserIdsForDevice`, `getOwnerTeamIdsForDevice`).

use sqlx::PgPool;
use uuid::Uuid;

/// Where a monitor that could not read who owns the network device it watches hands the device
/// over (`miscDataProps`): the create of its incident or alert reads them.
pub const DEVICE_WITH_OWNERS_UNREAD: &str = "networkDeviceWithOwnersUnread";

/// The people and the teams who own a network device.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetworkDeviceOwners {
    /// The people.
    pub user_ids: Vec<Uuid>,
    /// The teams.
    pub team_ids: Vec<Uuid>,
}

impl NetworkDeviceOwners {
    /// Reads who owns the device `device_id` of the project.
    ///
    /// # Errors
    ///
    /// When the database cannot be read.
    pub async fn read(
        pool: &PgPool,
        project_id: Uuid,
        device_id: Uuid,
    ) -> Result<Self, sqlx::Error> {
        let user_ids = sqlx::query_scalar(
            r#"SELECT DISTINCT "userId" FROM "NetworkDeviceOwnerUser"
               WHERE "projectId" = $1 AND "networkDeviceId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(device_id)
        .fetch_all(pool)
        .await?;
        let team_ids = sqlx::query_scalar(
            r#"SELECT DISTINCT "teamId" FROM "NetworkDeviceOwnerTeam"
               WHERE "projectId" = $1 AND "networkDeviceId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(device_id)
        .fetch_all(pool)
        .await?;
        Ok(Self { user_ids, team_ids })
    }
}
