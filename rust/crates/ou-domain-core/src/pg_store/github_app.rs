//! What the GitHub App does to a project and its code repositories. Each write goes through the
//! server's own records, as a person's do, so the workflows that start with a repository, and the
//! pages that show it, hear of it (#17493).

use super::{failed, PgCoreStore, STORE_UNAVAILABLE_MESSAGE};
use crate::shown_image_access::build_pg_service;
use crate::state::GitHubInstallationRepository;
use crate::DomainError;
use ou_db_pg::{find_table, DbError, InteractionProps, PgService, UpdateBy};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

fn table(name: &str) -> Result<&'static PgTableDescriptor, DomainError> {
    find_table(name).ok_or_else(|| DomainError::Internal(format!("There is no table {name}.")))
}

/// A write that failed, as the caller hears of it.
fn not_written(error: DbError) -> DomainError {
    tracing::warn!(%error, "What the GitHub App changed could not be written");
    DomainError::ServiceUnavailable(STORE_UNAVAILABLE_MESSAGE.to_string())
}

/// The App's installation, or none, as a project and a repository hold it.
fn on_installation(id: Option<&str>) -> Map<String, Value> {
    Map::from_iter([("gitHubAppInstallationId".to_string(), json!(id))])
}

/// A new repository, as Node's import writes one.
fn new_repository(
    project: Uuid,
    installation: &str,
    repo: &GitHubInstallationRepository,
    name: &str,
) -> Map<String, Value> {
    let mut data = on_installation(Some(installation));
    let main_branch = match repo.default_branch.trim() {
        "" => "main",
        branch => branch,
    };
    let url = match repo.html_url.trim() {
        "" => format!("https://github.com/{}", repo.full_name),
        url => url.to_string(),
    };
    for (column, value) in [
        ("projectId", json!(project)),
        ("name", json!(name)),
        ("description", json!(repo.description)),
        ("repositoryHostedAt", json!("GitHub")),
        ("organizationName", json!(repo.organization_name)),
        ("repositoryName", json!(repo.repository_name)),
        ("mainBranchName", json!(main_branch)),
        ("repositoryUrl", json!(url)),
        ("isGitHubCommandsEnabled", json!(true)),
        ("isProductionReviewEnabled", json!(true)),
    ] {
        data.insert(column.to_string(), value);
    }
    data
}

impl PgCoreStore {
    /// The server's records; without them, as in a test, the same tables and nothing that
    /// follows a write.
    fn written_through(&self) -> Arc<PgService> {
        self.records.clone().unwrap_or_else(|| {
            Arc::new(build_pg_service(
                self.pool(),
                self.encryption_secret.as_deref().unwrap_or_default(),
                self.previous_encryption_secret.as_deref(),
                false,
            ))
        })
    }

    /// Binds the installation to the project it was connected to.
    pub(super) async fn connect_to_installation(
        &self,
        project: Uuid,
        installation: &str,
    ) -> Result<(), DomainError> {
        let (projects, root) = (table("Project")?, InteractionProps::root());
        let data = on_installation(Some(installation));
        let service = self.written_through();
        let written = service.update_one_by_id(projects, project, data, None, &root);
        written.await.map(|_| ()).map_err(not_written)
    }

    /// Takes an installation that was uninstalled off the projects and repositories on it.
    pub(super) async fn forget_installation(&self, installation: &str) -> Result<(), DomainError> {
        let service = self.written_through();
        for name in ["Project", "CodeRepository"] {
            let update_by = UpdateBy::new(
                on_installation(Some(installation)),
                on_installation(None),
                InteractionProps::root(),
            );
            let written = service.update_by(table(name)?, update_by).await;
            written.map_err(not_written)?;
        }
        Ok(())
    }

    /// Adds the installation's repositories to the project, and moves those it has already onto
    /// this installation. How many were added, moved and passed over: one repository that cannot
    /// be written does not keep the others out.
    pub(super) async fn import_repositories(
        &self,
        project: Uuid,
        installation: &str,
        repos: &[GitHubInstallationRepository],
    ) -> Result<(u64, u64, u64), DomainError> {
        let (repositories, root) = (table("CodeRepository")?, InteractionProps::root());
        let service = self.written_through();
        let names: Vec<Option<String>> = sqlx::query_scalar(
            r#"SELECT "name" FROM "CodeRepository"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;
        let mut taken: HashSet<String> = names
            .into_iter()
            .flatten()
            .map(|name| name.to_lowercase())
            .collect();
        let (mut imported, mut reconnected, mut skipped) = (0u64, 0u64, 0u64);
        for repo in repos {
            let there: Vec<(Uuid, Option<String>, Option<String>)> = sqlx::query_as(
                r#"SELECT "_id", "repositoryHostedAt", "gitHubAppInstallationId"
                   FROM "CodeRepository"
                   WHERE "projectId" = $1
                     AND LOWER("organizationName") = LOWER($2)
                     AND LOWER("repositoryName") = LOWER($3)
                     AND "deletedAt" IS NULL"#,
            )
            .bind(project)
            .bind(&repo.organization_name)
            .bind(&repo.repository_name)
            .fetch_all(self.pool())
            .await
            .map_err(failed)?;
            for (id, hosted_at, on) in &there {
                if hosted_at.as_deref() != Some("GitHub") || on.as_deref() == Some(installation) {
                    skipped += 1;
                    continue;
                }
                let data = on_installation(Some(installation));
                let moved = service.update_one_by_id(repositories, *id, data, None, &root);
                if let Err(error) = moved.await {
                    tracing::error!(repository = %repo.full_name, %error, "Failed to move a repository onto its GitHub App installation");
                    skipped += 1;
                    continue;
                }
                reconnected += 1;
            }
            if !there.is_empty() {
                continue;
            }
            let name = repo.name_beside(&taken);
            let data = new_repository(project, installation, repo, &name);
            let added = service.create(repositories, data, &root, Vec::new());
            if let Err(error) = added.await {
                tracing::error!(repository = %repo.full_name, %error, "Failed to import a repository from GitHub");
                skipped += 1;
                continue;
            }
            taken.insert(name.to_lowercase());
            imported += 1;
        }
        Ok((imported, reconnected, skipped))
    }

    /// Deletes the repositories that were taken out of the installation, by their full names, and
    /// says how many.
    pub(super) async fn remove_repositories(
        &self,
        installation: &str,
        full_names: &[String],
    ) -> Result<u64, DomainError> {
        let (repositories, root) = (table("CodeRepository")?, InteractionProps::root());
        let service = self.written_through();
        let mut deleted = 0;
        for full_name in full_names {
            let Some((organization, name)) = full_name.split_once('/') else {
                continue;
            };
            let ids: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id" FROM "CodeRepository"
                   WHERE "gitHubAppInstallationId" = $1
                     AND LOWER("organizationName") = LOWER($2)
                     AND LOWER("repositoryName") = LOWER($3)
                     AND "deletedAt" IS NULL"#,
            )
            .bind(installation)
            .bind(organization)
            .bind(name)
            .fetch_all(self.pool())
            .await
            .map_err(failed)?;
            for id in ids {
                let gone = service.delete_one_by_id(repositories, id, false, &root);
                match gone.await {
                    Ok(gone) => deleted += gone,
                    Err(error) => {
                        tracing::error!(repository = %full_name, %error, "Failed to delete a repository that was taken out of the GitHub App");
                    }
                }
            }
        }
        Ok(deleted)
    }
}
