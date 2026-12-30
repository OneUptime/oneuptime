use super::super::*;
use super::InMemoryCoreStore;

#[async_trait]
impl GlobalConfigStore for InMemoryCoreStore {
    async fn get_global_config(&self) -> Result<GlobalConfigState, DomainError> {
        Ok(self.inner.read().global_config.clone())
    }

    async fn change_global_config(
        &self,
        change: &mut SettingsChange<'_>,
    ) -> Result<GlobalConfigState, DomainError> {
        let mut inner = self.inner.write();
        let mut settings = inner.global_config.clone();
        change(&mut settings)?;
        inner.global_config = settings.clone();
        Ok(settings)
    }

    async fn list_server_email_logs(
        &self,
        failed_only: bool,
        skip: u32,
        limit: u32,
    ) -> Result<(Vec<ServerEmailLogEntry>, bool), DomainError> {
        let guard = self.inner.read();
        let all: Vec<ServerEmailLogEntry> = guard
            .global_config
            .email_logs
            .iter()
            .enumerate()
            .filter_map(|(idx, raw)| {
                let obj = raw.as_object()?;
                let raw_status = obj.get("status").and_then(Value::as_str).unwrap_or("sent");
                let status = if raw_status.eq_ignore_ascii_case("failed")
                    || raw_status.eq_ignore_ascii_case("error")
                {
                    "failed"
                } else {
                    "sent"
                };
                if failed_only && status != "failed" {
                    return None;
                }
                let to_email = obj
                    .get("toEmail")
                    .or_else(|| obj.get("to"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let project_id = obj
                    .get("projectId")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let project_name = obj
                    .get("projectName")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| {
                        project_id.as_deref().and_then(|pid| {
                            guard
                                .projects
                                .get(&pid.to_ascii_lowercase())
                                .map(|p| p.name.clone())
                        })
                    });
                Some(ServerEmailLogEntry {
                    id: obj
                        .get("id")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("00000000-0000-4000-8000-{idx:012}")),
                    at: obj
                        .get("at")
                        .and_then(Value::as_str)
                        .unwrap_or("2026-01-01T00:00:00.000Z")
                        .to_string(),
                    to_email,
                    subject: obj
                        .get("subject")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    template_name: obj
                        .get("templateName")
                        .or_else(|| obj.get("templateType"))
                        .and_then(Value::as_str)
                        .map(|t| t.strip_suffix(".hbs").unwrap_or(t).to_string()),
                    status: status.to_string(),
                    status_message: obj
                        .get("statusMessage")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    project_id,
                    project_name,
                })
            })
            .collect();
        let start = usize::try_from(skip).unwrap_or(usize::MAX);
        let take = usize::try_from(limit).unwrap_or(25);
        if start >= all.len() {
            return Ok((Vec::new(), false));
        }
        let slice = &all[start..];
        let has_more = slice.len() > take;
        Ok((slice.iter().take(take).cloned().collect(), has_more))
    }
}

#[async_trait]
impl SettingsStore for InMemoryCoreStore {
    async fn get_file_by_id(&self, id: &str) -> Result<Option<StoredFileRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .files
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn get_file_by_access_token(
        &self,
        token: &str,
    ) -> Result<Option<StoredFileRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .files
            .values()
            .find(|f| f.image_access_token.as_deref() == Some(token))
            .cloned())
    }

    async fn get_custom_field_record(
        &self,
        project_id: &str,
        record_kind: &str,
        record_id: &str,
    ) -> Result<Option<CustomFieldRecordEntry>, DomainError> {
        Ok(self
            .inner
            .read()
            .custom_field_records
            .get(&(
                project_id.to_ascii_lowercase(),
                record_kind.to_ascii_lowercase(),
                record_id.to_ascii_lowercase(),
            ))
            .cloned())
    }

    async fn get_custom_field_definition(
        &self,
        table_path: &str,
        field_id: &str,
    ) -> Result<Option<CustomFieldDefinitionEntry>, DomainError> {
        Ok(self
            .inner
            .read()
            .custom_field_definitions
            .get(&(
                table_path.to_ascii_lowercase(),
                field_id.to_ascii_lowercase(),
            ))
            .cloned())
    }

    async fn get_domain(&self, id: &str) -> Result<Option<DomainRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .domains
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn mark_domain_verified(
        &self,
        looked_up: &DomainRecord,
        _caller: &InteractionProps,
    ) -> Result<bool, DomainError> {
        let mut inner = self.inner.write();
        let Some(kept) = inner.domains.get_mut(&looked_up.id.to_ascii_lowercase()) else {
            return Ok(false);
        };
        let is_as_looked_up = kept.domain == looked_up.domain
            && kept.verification_token == looked_up.verification_token;
        kept.is_verified |= is_as_looked_up;
        Ok(is_as_looked_up)
    }

    async fn get_acme_challenge(
        &self,
        token: &str,
    ) -> Result<Option<AcmeChallengeRecord>, DomainError> {
        Ok(self.inner.read().acme_challenges.get(token).cloned())
    }

    async fn record_github_webhook(
        &self,
        event_name: &str,
        payload: Value,
    ) -> Result<(), DomainError> {
        let mut guard = self.inner.write();
        if event_name == "installation"
            && payload.get("action").and_then(Value::as_str) == Some("deleted")
        {
            let inst_id = payload
                .get("installation")
                .and_then(|i| i.get("id"))
                .and_then(|v| match v {
                    Value::Number(n) => Some(n.to_string()),
                    Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
                    _ => None,
                });
            if let Some(inst_id) = inst_id {
                for project in guard.projects.values_mut() {
                    if project.github_app_installation_id.as_deref() == Some(inst_id.as_str()) {
                        project.github_app_installation_id = None;
                    }
                }
                for repo in &mut guard.github_code_repositories {
                    if repo.git_hub_app_installation_id.as_deref() == Some(inst_id.as_str()) {
                        repo.git_hub_app_installation_id = None;
                    }
                }
            }
        }
        guard
            .github_webhooks
            .push((event_name.to_string(), payload));
        Ok(())
    }

    async fn bind_project_github_installation(
        &self,
        project_id: &str,
        installation_id: &str,
    ) -> Result<(), DomainError> {
        let mut guard = self.inner.write();
        if let Some(project) = guard.projects.get_mut(&project_id.to_ascii_lowercase()) {
            project.github_app_installation_id = Some(installation_id.to_string());
        }
        Ok(())
    }

    async fn list_project_ids_for_github_installation(
        &self,
        installation_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        Ok(self
            .inner
            .read()
            .projects
            .values()
            .filter(|p| p.github_app_installation_id.as_deref() == Some(installation_id))
            .map(|p| p.id.clone())
            .collect())
    }

    async fn import_github_repositories_for_project(
        &self,
        project_id: &str,
        installation_id: &str,
        repos: &[GitHubInstallationRepository],
    ) -> Result<(u64, u64, u64), DomainError> {
        let mut guard = self.inner.write();
        let (mut imported, mut reconnected, mut skipped) = (0u64, 0u64, 0u64);
        for repo in repos {
            let ext_id = repo
                .external_id
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty());
            if let Some(existing) = guard.github_code_repositories.iter_mut().find(|r| {
                if !r.project_id.eq_ignore_ascii_case(project_id) {
                    return false;
                }
                if let Some(id) = ext_id {
                    if r.external_id.as_deref() == Some(id) {
                        return true;
                    }
                    if r.external_id.is_some() {
                        return false;
                    }
                }
                r.organization_name
                    .eq_ignore_ascii_case(&repo.organization_name)
                    && r.repository_name
                        .eq_ignore_ascii_case(&repo.repository_name)
            }) {
                if let Some(id) = ext_id {
                    existing.external_id = Some(id.to_string());
                }
                existing.organization_name = repo.organization_name.clone();
                existing.repository_name = repo.repository_name.clone();
                if existing.git_hub_app_installation_id.as_deref() == Some(installation_id) {
                    skipped += 1;
                } else {
                    existing.git_hub_app_installation_id = Some(installation_id.to_string());
                    reconnected += 1;
                }
                continue;
            }
            let taken = guard
                .github_code_repositories
                .iter()
                .filter(|r| r.project_id.eq_ignore_ascii_case(project_id))
                .map(|r| r.name.to_lowercase())
                .collect();
            guard
                .github_code_repositories
                .push(GitHubCodeRepositoryRecord {
                    id: uuid::Uuid::new_v4().to_string(),
                    project_id: project_id.to_string(),
                    name: repo.name_beside(&taken),
                    organization_name: repo.organization_name.clone(),
                    repository_name: repo.repository_name.clone(),
                    main_branch_name: if repo.default_branch.trim().is_empty() {
                        "main".to_string()
                    } else {
                        repo.default_branch.clone()
                    },
                    git_hub_app_installation_id: Some(installation_id.to_string()),
                    external_id: ext_id.map(str::to_string),
                });
            imported += 1;
        }
        Ok((imported, reconnected, skipped))
    }

    async fn remove_github_repositories_for_installation(
        &self,
        installation_id: &str,
        full_names: &[String],
    ) -> Result<u64, DomainError> {
        let mut guard = self.inner.write();
        let before = guard.github_code_repositories.len();
        guard.github_code_repositories.retain(|r| {
            if r.git_hub_app_installation_id.as_deref() != Some(installation_id) {
                return true;
            }
            !full_names.iter().any(|full| {
                full.split_once('/').is_some_and(|(org, name)| {
                    r.organization_name.eq_ignore_ascii_case(org)
                        && r.repository_name.eq_ignore_ascii_case(name)
                })
            })
        });
        Ok(u64::try_from(before - guard.github_code_repositories.len()).unwrap_or(0))
    }

    async fn find_connected_github_repository(
        &self,
        installation_id: &str,
        org: &str,
        repo: &str,
    ) -> Result<Option<GitHubCodeRepositoryRecord>, DomainError> {
        let guard = self.inner.read();
        Ok(guard
            .github_code_repositories
            .iter()
            .find(|r| {
                r.git_hub_app_installation_id.as_deref() == Some(installation_id)
                    && r.organization_name.eq_ignore_ascii_case(org)
                    && r.repository_name.eq_ignore_ascii_case(repo)
                    && guard
                        .projects
                        .get(&r.project_id.to_ascii_lowercase())
                        .is_some_and(|p| {
                            p.github_app_installation_id.as_deref() == Some(installation_id)
                        })
            })
            .cloned())
    }

    async fn sync_github_repository_identity(
        &self,
        installation_id: &str,
        external_id: Option<&str>,
        org: &str,
        repo: &str,
        _repository_url: Option<&str>,
        previous: Option<(&str, &str)>,
    ) -> Result<bool, DomainError> {
        let mut guard = self.inner.write();
        let ext_id = external_id.map(str::trim).filter(|id| !id.is_empty());
        let bound_projects: std::collections::HashSet<String> = guard
            .projects
            .values()
            .filter(|p| p.github_app_installation_id.as_deref() == Some(installation_id))
            .map(|p| p.id.to_ascii_lowercase())
            .collect();
        let mut matched = false;
        for row in &mut guard.github_code_repositories {
            if row.git_hub_app_installation_id.as_deref() != Some(installation_id)
                || !bound_projects.contains(&row.project_id.to_ascii_lowercase())
            {
                continue;
            }
            let by_id = ext_id.is_some_and(|id| row.external_id.as_deref() == Some(id));
            let by_name = row.external_id.is_none()
                && ((row.organization_name.eq_ignore_ascii_case(org)
                    && row.repository_name.eq_ignore_ascii_case(repo))
                    || previous.is_some_and(|(po, pr)| {
                        row.organization_name.eq_ignore_ascii_case(po)
                            && row.repository_name.eq_ignore_ascii_case(pr)
                    }));
            if by_id || by_name {
                if let Some(id) = ext_id {
                    row.external_id = Some(id.to_string());
                }
                row.organization_name = org.to_string();
                row.repository_name = repo.to_string();
                matched = true;
            }
        }
        Ok(matched)
    }
}
