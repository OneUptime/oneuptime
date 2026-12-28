//! Which project an installation of the OneUptime GitHub App belongs to (Node's
//! `GitHubInstallationBinding`).
//!
//! The project's `gitHubAppInstallationId` is the one record of it, written only once
//! GitHub confirmed the installation is the installer's. Every path that turns an
//! installation into GitHub access reads it from there, rather than from the record it
//! was handed.

use ou_db_pg::{DbError, InteractionProps, PgService};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{object, table};

/// The table a project's installation is kept on.
const PROJECT_TABLE: &str = "Project";

/// What a caller is told when the installation is not its project's - the same whether
/// it is another project's or no installation at all.
pub const INSTALLATION_NOT_BOUND_MESSAGE: &str = "This GitHub App installation is not connected to this project. Please connect the repository from Project Settings using the GitHub App.";

/// The installation the project owns, or `None` if it has none.
pub async fn bound_installation_id(
    db: &PgService,
    project_id: Uuid,
) -> Result<Option<String>, DbError> {
    let found = db
        .find_by(
            table(PROJECT_TABLE)?,
            object([("_id", json!(project_id.to_string()))]),
            Some(&object([
                ("_id", json!(true)),
                ("gitHubAppInstallationId", json!(true)),
            ])),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found
        .rows
        .first()
        .and_then(|project| project.get("gitHubAppInstallationId"))
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_string))
}

/// Whether `installation_id` is the installation bound to the project.
pub async fn is_installation_bound_to_project(
    db: &PgService,
    project_id: Uuid,
    installation_id: &str,
) -> Result<bool, DbError> {
    if installation_id.is_empty() {
        return Ok(false);
    }
    let found = db
        .find_by(
            table(PROJECT_TABLE)?,
            object([
                ("_id", json!(project_id.to_string())),
                ("gitHubAppInstallationId", json!(installation_id)),
            ]),
            Some(&object([("_id", json!(true))])),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(!found.rows.is_empty())
}

/// Whether a repository's installation is its project's: never for a repository that
/// names no project or no installation.
pub async fn is_repository_installation_bound(
    db: &PgService,
    project_id: Option<Uuid>,
    installation_id: Option<&str>,
) -> Result<bool, DbError> {
    match (project_id, installation_id.filter(|id| !id.is_empty())) {
        (Some(project_id), Some(installation_id)) => {
            is_installation_bound_to_project(db, project_id, installation_id).await
        }
        _ => Ok(false),
    }
}

/// Refuses an installation that is not the project's, where going on would hand out
/// another project's access.
pub async fn assert_installation_bound_to_project(
    db: &PgService,
    project_id: Uuid,
    installation_id: &str,
) -> Result<(), DbError> {
    if is_installation_bound_to_project(db, project_id, installation_id).await? {
        return Ok(());
    }
    Err(DbError::BadData(INSTALLATION_NOT_BOUND_MESSAGE.to_string()))
}
