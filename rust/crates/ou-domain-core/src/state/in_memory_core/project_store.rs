use super::super::*;
use super::InMemoryCoreStore;

#[async_trait]
impl ProjectStore for InMemoryCoreStore {
    async fn get_project(&self, project_id: &str) -> Result<Option<ProjectRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .projects
            .get(&project_id.to_ascii_lowercase())
            .filter(|p| !p.is_deleted)
            .cloned())
    }

    async fn get_project_plan_limits(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectPlanLimits>, DomainError> {
        let key = project_id.to_ascii_lowercase();
        let data = self.inner.read();
        Ok(data.projects.get(&key).filter(|p| !p.is_deleted).map(|_| {
            data.project_plan_limits
                .get(&key)
                .cloned()
                .unwrap_or_default()
        }))
    }

    async fn upsert_project(&self, project: ProjectRecord) -> Result<(), DomainError> {
        self.inner
            .write()
            .projects
            .insert(project.id.to_ascii_lowercase(), project);
        Ok(())
    }

    async fn list_projects(&self) -> Result<Vec<ProjectRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .projects
            .values()
            .filter(|p| !p.is_deleted)
            .cloned()
            .collect())
    }

    async fn get_member_onboarding(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<MemberOnboardingState, DomainError> {
        Ok(self
            .inner
            .read()
            .onboarding
            .get(&(
                project_id.to_ascii_lowercase(),
                user_id.to_ascii_lowercase(),
            ))
            .cloned()
            .unwrap_or_default())
    }

    async fn set_member_onboarding(
        &self,
        project_id: &str,
        user_id: &str,
        state: MemberOnboardingState,
    ) -> Result<(), DomainError> {
        self.inner.write().onboarding.insert(
            (
                project_id.to_ascii_lowercase(),
                user_id.to_ascii_lowercase(),
            ),
            state,
        );
        Ok(())
    }

    async fn get_team(&self, team_id: &str) -> Result<Option<TeamRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .teams
            .get(&team_id.to_ascii_lowercase())
            .cloned())
    }

    async fn list_teams_in_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<TeamRecord>, DomainError> {
        let pid = project_id.to_ascii_lowercase();
        Ok(self
            .inner
            .read()
            .teams
            .values()
            .filter(|t| t.project_id.eq_ignore_ascii_case(&pid))
            .cloned()
            .collect())
    }

    async fn get_team_member(&self, id: &str) -> Result<Option<TeamMemberRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .team_members
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn list_team_members_in_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<TeamMemberRecord>, DomainError> {
        let pid = project_id.to_ascii_lowercase();
        Ok(self
            .inner
            .read()
            .team_members
            .values()
            .filter(|m| m.project_id.eq_ignore_ascii_case(&pid))
            .cloned()
            .collect())
    }

    async fn list_team_members_for_user(
        &self,
        user_id: &str,
    ) -> Result<Vec<TeamMemberRecord>, DomainError> {
        let uid = user_id.to_ascii_lowercase();
        Ok(self
            .inner
            .read()
            .team_members
            .values()
            .filter(|m| {
                m.user_id
                    .as_deref()
                    .is_some_and(|u| u.eq_ignore_ascii_case(&uid))
            })
            .cloned()
            .collect())
    }

    async fn list_all_team_members(&self) -> Result<Vec<TeamMemberRecord>, DomainError> {
        Ok(self.inner.read().team_members.values().cloned().collect())
    }

    async fn upsert_team_member(&self, member: TeamMemberRecord) -> Result<(), DomainError> {
        self.inner
            .write()
            .team_members
            .insert(member.id.to_ascii_lowercase(), member);
        Ok(())
    }

    async fn delete_team_member(&self, id: &str) -> Result<bool, DomainError> {
        Ok(self
            .inner
            .write()
            .team_members
            .remove(&id.to_ascii_lowercase())
            .is_some())
    }

    async fn is_active_project_member(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<bool, DomainError> {
        let pid = project_id.to_ascii_lowercase();
        let uid = user_id.to_ascii_lowercase();
        Ok(self.inner.read().team_members.values().any(|m| {
            m.project_id.eq_ignore_ascii_case(&pid)
                && m.has_accepted_invitation
                && m.user_id
                    .as_deref()
                    .is_some_and(|u| u.eq_ignore_ascii_case(&uid))
        }))
    }

    async fn update_billing_invoice_status(
        &self,
        project_id: &str,
        payment_provider_invoice_id: &str,
        status: &str,
    ) -> Result<(), DomainError> {
        let mut inner = self.inner.write();
        if let Some(project) = inner.projects.get_mut(&project_id.to_ascii_lowercase()) {
            for inv in &mut project.invoices {
                if inv.id == payment_provider_invoice_id {
                    inv.status = status.to_string();
                }
            }
        }
        Ok(())
    }

    async fn get_project_welcome_checklist(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectWelcomeChecklistRow>, DomainError> {
        let key = project_id.to_ascii_lowercase();
        let inner = self.inner.read();
        let Some(project) = inner.projects.get(&key).filter(|p| !p.is_deleted) else {
            return Ok(None);
        };
        Ok(Some(ProjectWelcomeChecklistRow {
            goals: inner.welcome_checklist_goals.get(&key).cloned(),
            welcome_checklist_state: inner.welcome_checklist_states.get(&key).cloned(),
            plan_name: Some(project.plan.as_str().to_string()),
            payment_provider_plan_id: project.payment_provider_plan_id.clone(),
        }))
    }

    async fn mutate_project_welcome_checklist(
        &self,
        project_id: &str,
        mutation: WelcomeChecklistMutation,
    ) -> Result<Value, DomainError> {
        let key = project_id.to_ascii_lowercase();
        let mut inner = self.inner.write();
        if !inner.projects.get(&key).is_some_and(|p| !p.is_deleted) {
            return Err(DomainError::NotFound("Project not found.".to_string()));
        }
        let current = inner.welcome_checklist_states.get(&key);
        let (next_state, next_goals, changed) =
            apply_welcome_checklist_mutation(current, &mutation);
        if let Some(goals) = next_goals {
            inner.welcome_checklist_goals.insert(key.clone(), goals);
            inner
                .welcome_checklist_states
                .insert(key, next_state.clone());
        } else if changed {
            inner
                .welcome_checklist_states
                .insert(key, next_state.clone());
        }
        Ok(next_state)
    }

    async fn list_project_milestones(&self, project_id: &str) -> Result<Vec<String>, DomainError> {
        let key = project_id.to_ascii_lowercase();
        Ok(self
            .inner
            .read()
            .project_milestones
            .get(&key)
            .cloned()
            .unwrap_or_default())
    }

    async fn read_legacy_checklist_counts(
        &self,
        project_id: &str,
    ) -> Result<LegacyChecklistCounts, DomainError> {
        let key = project_id.to_ascii_lowercase();
        let inner = self.inner.read();
        if let Some(counts) = inner.legacy_checklist_counts.get(&key) {
            return Ok(*counts);
        }
        let monitors = inner
            .monitors
            .values()
            .filter(|m| m.project_id.eq_ignore_ascii_case(&key))
            .count() as u64;
        let team_members = inner
            .team_members
            .values()
            .filter(|m| m.project_id.eq_ignore_ascii_case(&key))
            .count() as u64;
        Ok(LegacyChecklistCounts {
            monitors,
            status_pages: 0,
            team_members,
            on_call_policies: 0,
        })
    }

    async fn has_finished_tool_import(&self, project_id: &str) -> Result<bool, DomainError> {
        let key = project_id.to_ascii_lowercase();
        Ok(self.inner.read().finished_tool_imports.contains(&key))
    }

    async fn has_policy_that_pages_someone(
        &self,
        project_id: &str,
        _custom_channels_are_active: bool,
    ) -> Result<bool, DomainError> {
        let key = project_id.to_ascii_lowercase();
        Ok(self.inner.read().policies_paging_someone.contains(&key))
    }

    async fn has_pending_project_invitation(&self, project_id: &str) -> Result<bool, DomainError> {
        let key = project_id.to_ascii_lowercase();
        Ok(self
            .inner
            .read()
            .team_members
            .values()
            .any(|m| m.project_id.eq_ignore_ascii_case(&key) && !m.has_accepted_invitation))
    }

    async fn can_user_be_paged_by_phone_or_app(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Option<bool>, DomainError> {
        let pid = project_id.to_ascii_lowercase();
        let uid = user_id.to_ascii_lowercase();
        let inner = self.inner.read();
        let is_member = inner.team_members.values().any(|m| {
            m.project_id.eq_ignore_ascii_case(&pid)
                && m.has_accepted_invitation
                && m.user_id
                    .as_deref()
                    .is_some_and(|u| u.eq_ignore_ascii_case(&uid))
        });
        if !is_member {
            return Ok(None);
        }
        if let Some(&explicit) = inner
            .user_phone_or_app_reachable
            .get(&(pid.clone(), uid.clone()))
        {
            return Ok(Some(explicit));
        }
        let has_phone = inner.notification_channels.values().any(|ch| {
            ch.project_id.eq_ignore_ascii_case(&pid)
                && ch.user_id.eq_ignore_ascii_case(&uid)
                && ch.is_verified
                && matches!(
                    ch.kind,
                    VerificationChannelKind::Sms
                        | VerificationChannelKind::Call
                        | VerificationChannelKind::WhatsApp
                )
        });
        let has_push = inner.push_devices.values().any(|dev| {
            dev.project_id.eq_ignore_ascii_case(&pid)
                && dev.user_id.eq_ignore_ascii_case(&uid)
                && dev.is_verified
        });
        Ok(Some(has_phone || has_push))
    }
}
