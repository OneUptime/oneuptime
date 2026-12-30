//! What the GitHub App does to a project and its code repositories. Each write goes through the
//! server's own records, as a person's do, so the workflows that start with a repository, and the
//! pages that show it, hear of it (#17493).

use super::{failed, not_written, table, PgCoreStore};
use crate::state::GitHubInstallationRepository;
use crate::DomainError;
use ou_db_pg::{DbError, InteractionProps, UpdateBy};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use uuid::Uuid;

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
    /// be written does not keep the others out. When a try later may take one that this one did
    /// not, the answer is an error, once the others are in.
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
        let mut unwritten: Option<DbError> = None;
        for repo in repos {
            let ext_id = repo
                .external_id
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty());
            type ExistingGitHubRepoRow = (
                Uuid,
                Option<String>,
                Option<String>,
                String,
                String,
                Option<String>,
                Option<String>,
            );
            let there: Vec<ExistingGitHubRepoRow> = sqlx::query_as(
                r#"SELECT "_id", "repositoryHostedAt", "gitHubAppInstallationId",
                          COALESCE("organizationName", ''), COALESCE("repositoryName", ''),
                          "repositoryUrl", "codeHostRepositoryId"
                   FROM "CodeRepository"
                   WHERE "projectId" = $1
                     AND "deletedAt" IS NULL
                     AND (
                       ($4::text IS NOT NULL AND "repositoryHostedAt" = 'GitHub' AND "codeHostRepositoryId" = $4)
                       OR (
                         ($4::text IS NULL OR "codeHostRepositoryId" IS NULL)
                         AND LOWER("organizationName") = LOWER($2)
                         AND LOWER("repositoryName") = LOWER($3)
                       )
                     )"#,
            )
            .bind(project)
            .bind(&repo.organization_name)
            .bind(&repo.repository_name)
            .bind(ext_id)
            .fetch_all(self.pool())
            .await
            .map_err(failed)?;
            for (id, hosted_at, on, stored_org, stored_repo, stored_url, stored_ext_id) in &there {
                if hosted_at.as_deref() != Some("GitHub") {
                    skipped += 1;
                    continue;
                }
                let expected_url = match repo.html_url.trim() {
                    "" => format!("https://github.com/{}", repo.full_name),
                    url => url.to_string(),
                };
                let renamed = !stored_org.eq_ignore_ascii_case(&repo.organization_name)
                    || !stored_repo.eq_ignore_ascii_case(&repo.repository_name)
                    || stored_url.as_deref() != Some(expected_url.as_str());
                let moving_installation = on.as_deref() != Some(installation);
                let mut data = Map::new();
                if moving_installation {
                    data.insert("gitHubAppInstallationId".to_string(), json!(installation));
                }
                if renamed {
                    data.insert(
                        "organizationName".to_string(),
                        json!(repo.organization_name),
                    );
                    data.insert("repositoryName".to_string(), json!(repo.repository_name));
                    data.insert("repositoryUrl".to_string(), json!(expected_url));
                }
                if !data.is_empty() {
                    let moved = service.update_one_by_id(repositories, *id, data, None, &root);
                    if let Err(error) = moved.await {
                        tracing::error!(repository = %repo.full_name, %error, "Failed to update a repository from its GitHub App installation");
                        unwritten = unwritten.or((!error.is_refusal()).then_some(error));
                        skipped += 1;
                        continue;
                    }
                }
                if let Some(ext_id) = ext_id {
                    if stored_ext_id.as_deref() != Some(ext_id) {
                        self.set_code_host_repository_id(Some(project), *id, ext_id)
                            .await;
                    }
                }
                if moving_installation {
                    reconnected += 1;
                } else {
                    skipped += 1;
                }
            }
            if !there.is_empty() {
                continue;
            }
            let name = repo.name_beside(&taken);
            let data = new_repository(project, installation, repo, &name);
            let added = service.create(repositories, data, &root, Vec::new());
            match added.await {
                Ok(created) => {
                    if let (Some(ext_id), Some(id)) = (
                        ext_id,
                        created
                            .record
                            .get("_id")
                            .and_then(Value::as_str)
                            .and_then(|s| Uuid::parse_str(s).ok()),
                    ) {
                        self.set_code_host_repository_id(Some(project), id, ext_id)
                            .await;
                    }
                    taken.insert(name.to_lowercase());
                    imported += 1;
                }
                Err(error) => {
                    tracing::error!(repository = %repo.full_name, %error, "Failed to import a repository from GitHub");
                    unwritten = unwritten.or((!error.is_refusal()).then_some(error));
                    skipped += 1;
                }
            }
        }
        match unwritten {
            Some(error) => Err(not_written(error)),
            None => Ok((imported, reconnected, skipped)),
        }
    }

    async fn set_code_host_repository_id(
        &self,
        project_id: Option<Uuid>,
        id: Uuid,
        external_id: &str,
    ) {
        if let Err(error) =
            ou_db_pg::code_repository_ids::set(self.pool(), project_id, id, external_id).await
        {
            tracing::warn!(%id, %error, "Failed to save codeHostRepositoryId on CodeRepository");
        }
    }

    /// Backfills `codeHostRepositoryId` and updates `organizationName`, `repositoryName`, and
    /// `repositoryUrl` on connected GitHub repositories of `installation_id` when a verified
    /// webhook reports a rename, transfer, or first-seen `repository.id`.
    pub(super) async fn sync_repository_identity(
        &self,
        installation_id: &str,
        external_id: Option<&str>,
        organization_name: &str,
        repository_name: &str,
        repository_url: Option<&str>,
        previous: Option<(&str, &str)>,
    ) -> Result<bool, DomainError> {
        let ext_id = external_id.map(str::trim).filter(|id| !id.is_empty());
        let prev_org = previous.map(|(o, _)| o);
        let prev_repo = previous.map(|(_, r)| r);
        type SyncGitHubRepoRow = (Uuid, String, String, Option<String>, Option<String>);
        let rows: Vec<SyncGitHubRepoRow> = sqlx::query_as(
            r#"SELECT cr."_id", COALESCE(cr."organizationName", ''),
                      COALESCE(cr."repositoryName", ''), cr."repositoryUrl",
                      cr."codeHostRepositoryId"
               FROM "CodeRepository" cr
               INNER JOIN "Project" p ON p."_id" = cr."projectId" AND p."deletedAt" IS NULL
               WHERE cr."gitHubAppInstallationId" = $1
                 AND p."gitHubAppInstallationId" = $1
                 AND cr."repositoryHostedAt" = 'GitHub'
                 AND cr."deletedAt" IS NULL
                 AND (
                   ($2::text IS NOT NULL AND cr."codeHostRepositoryId" = $2)
                   OR (
                     ($2::text IS NULL OR cr."codeHostRepositoryId" IS NULL)
                     AND (
                       (LOWER(cr."organizationName") = LOWER($3) AND LOWER(cr."repositoryName") = LOWER($4))
                       OR ($5::text IS NOT NULL AND $6::text IS NOT NULL
                           AND LOWER(cr."organizationName") = LOWER($5)
                           AND LOWER(cr."repositoryName") = LOWER($6))
                     )
                   )
                 )"#,
        )
        .bind(installation_id)
        .bind(ext_id)
        .bind(organization_name)
        .bind(repository_name)
        .bind(prev_org)
        .bind(prev_repo)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;

        if rows.is_empty() {
            return Ok(false);
        }
        let (repositories, root) = (table("CodeRepository")?, InteractionProps::root());
        let service = self.written_through();
        let next_url = repository_url
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("https://github.com/{organization_name}/{repository_name}"));
        for (id, stored_org, stored_repo, stored_url, stored_ext_id) in rows {
            let renamed = !stored_org.eq_ignore_ascii_case(organization_name)
                || !stored_repo.eq_ignore_ascii_case(repository_name)
                || (stored_url.is_some() && stored_url.as_deref() != Some(next_url.as_str()));
            if renamed {
                let mut data = Map::new();
                data.insert("organizationName".to_string(), json!(organization_name));
                data.insert("repositoryName".to_string(), json!(repository_name));
                data.insert("repositoryUrl".to_string(), json!(next_url));
                service
                    .update_one_by_id(repositories, id, data, None, &root)
                    .await
                    .map_err(not_written)?;
            }
            if let Some(ext_id) = ext_id {
                if stored_ext_id.as_deref() != Some(ext_id) {
                    self.set_code_host_repository_id(None, id, ext_id).await;
                }
            }
        }
        Ok(true)
    }

    /// Deletes the repositories that were taken out of the installation, by their full names, and
    /// says how many. When a try later may delete one that this one did not, the answer is an
    /// error, once the others are deleted.
    pub(super) async fn remove_repositories(
        &self,
        installation: &str,
        full_names: &[String],
    ) -> Result<u64, DomainError> {
        let (repositories, root) = (table("CodeRepository")?, InteractionProps::root());
        let service = self.written_through();
        let mut deleted = 0;
        let mut undeleted: Option<DbError> = None;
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
                        undeleted = undeleted.or((!error.is_refusal()).then_some(error));
                    }
                }
            }
        }
        match undeleted {
            Some(error) => Err(not_written(error)),
            None => Ok(deleted),
        }
    }
}
