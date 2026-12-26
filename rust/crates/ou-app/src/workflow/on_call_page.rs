//! What a workflow's Page steps page with ([`OnCallPager`]), as the run they are of.
//!
//! What the workflow runs as ([`RunPrincipal`]) decides whether it may page at all, which teams,
//! schedules, policies, incidents and alerts it finds, and whether it may create the alert that
//! something new becomes. A private incident or alert is never found: no workflow sees one.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use ou_db_pg::PgService;
use ou_domain_incidents::escalation::EscalationEngine;
use ou_domain_incidents::on_call_page::OnCallPager;
use ou_notifications::on_call_pages::{
    PageAbout, PageError, PageRecordKind, PageRequest, PageTargets,
};
use ou_workflow::{
    OnCallPageAbout, OnCallPageAs, OnCallPageBackend, OnCallPageRequest, OnCallPageResult,
    PageTargetKind, PagedPerson, RunPrincipal, WorkflowError,
};
use sqlx::PgPool;
use uuid::Uuid;

/// What a page that failed for a reason that is not the workflow's says; why is in the log.
const COULD_NOT_BE_SENT: &str = "Nobody was paged: the page could not be sent.";

/// Why a page with nobody to act as is refused: every page of a run has its run.
const NOBODY_ASKS: &str =
    "Nobody was paged. This page does not say which workflow run it is of, so OneUptime cannot tell whom it may page.";

/// Pages for the Page steps, as the run they are of.
pub(super) struct PgWorkflowOnCallPageBackend(OnCallPager);

impl fmt::Debug for PgWorkflowOnCallPageBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgWorkflowOnCallPageBackend")
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl OnCallPageBackend for PgWorkflowOnCallPageBackend {
    /// A page of no run has nobody's permissions, so it pages nobody.
    async fn page(&self, _request: OnCallPageRequest) -> Result<OnCallPageResult, WorkflowError> {
        Err(WorkflowError::NotAuthorized(NOBODY_ASKS.to_string()))
    }

    async fn page_with_principal(
        &self,
        request: OnCallPageRequest,
        principal: Option<&RunPrincipal>,
    ) -> Result<OnCallPageResult, WorkflowError> {
        match principal {
            Some(principal) => self.page_as(&request, principal).await,
            None => self.page(request).await,
        }
    }
}

impl PgWorkflowOnCallPageBackend {
    pub(super) fn new(
        pool: PgPool,
        service: Arc<PgService>,
        engine: Arc<EscalationEngine>,
    ) -> Self {
        Self(OnCallPager::new(pool, service, engine))
    }

    /// Pages whom `request` names, as the run of `principal`.
    async fn page_as(
        &self,
        request: &OnCallPageRequest,
        principal: &RunPrincipal,
    ) -> Result<OnCallPageResult, WorkflowError> {
        let grant = principal.grant().map_err(WorkflowError::NotAuthorized)?;
        let props = principal.props(&grant);
        let project_id = Uuid::parse_str(request.project_id.trim()).map_err(|_| {
            WorkflowError::BadData(format!("Invalid projectId: {}", request.project_id))
        })?;
        if props.normalized_tenant_id() != Some(project_id.to_string()) {
            return Err(WorkflowError::NotAuthorized(NOBODY_ASKS.to_string()));
        }
        let page = PageRequest {
            project_id,
            targets: targets_of(request),
            about: about_of(&request.about)?,
            as_observers: request.page_as == OnCallPageAs::Observers,
            props,
        };
        let page = self.0.page(&page).await.map_err(|error| match error {
            PageError::NotAllowed(words) => WorkflowError::NotAuthorized(words),
            PageError::Refused(words) => WorkflowError::BadData(words),
            PageError::Failed => WorkflowError::Internal(COULD_NOT_BE_SENT.to_string()),
        })?;

        let succeeded = !page.paged.is_empty() || !page.started_policies.is_empty();
        let id_when = |kind| (page.record.kind == kind).then(|| page.record.id.to_string());
        Ok(OnCallPageResult {
            succeeded,
            error: (!succeeded).then(|| page.summary.clone()),
            summary: page.summary,
            alert_id: id_when(PageRecordKind::Alert),
            incident_id: id_when(PageRecordKind::Incident),
            paged_users: page
                .paged
                .into_iter()
                .map(|person| PagedPerson {
                    user_id: person.user_id.to_string(),
                    name: person.name,
                    email: person.email,
                })
                .collect(),
            started_policy_ids: page
                .started_policies
                .iter()
                .map(|policy| policy.id.to_string())
                .collect(),
        })
    }
}

/// Whom the step names. It hands on only what reads as an id.
fn targets_of(request: &OnCallPageRequest) -> PageTargets {
    let ids = request.target_ids.iter();
    let ids: Vec<Uuid> = ids
        .filter_map(|id| Uuid::parse_str(id.trim()).ok())
        .collect();
    let mut targets = PageTargets::default();
    match request.target_kind {
        PageTargetKind::Users => {
            targets.user_ids = ids;
            targets.user_emails.clone_from(&request.target_emails);
        }
        PageTargetKind::Teams => targets.team_ids = ids,
        PageTargetKind::OnCallSchedules => targets.schedule_ids = ids,
        PageTargetKind::OnCallPolicies => targets.policy_ids = ids,
    }
    targets
}

/// What the step pages about. An id that is none is nobody's.
fn about_of(about: &OnCallPageAbout) -> Result<PageAbout, WorkflowError> {
    let id_of = |what: &str, named: &str| {
        let named = named.trim();
        Uuid::parse_str(named).map_err(|_| {
            WorkflowError::BadData(format!("Nobody was paged. No {what} has the ID {named}."))
        })
    };
    let record = |kind: PageRecordKind, named: &str| {
        Ok(PageAbout::Record {
            kind,
            id: id_of(kind.noun(), named)?,
            message: None,
        })
    };
    match about {
        OnCallPageAbout::Incident { incident_id } => record(PageRecordKind::Incident, incident_id),
        OnCallPageAbout::Alert { alert_id } => record(PageRecordKind::Alert, alert_id),
        OnCallPageAbout::NewAlert {
            title,
            message,
            alert_severity,
        } => {
            let severity = alert_severity.as_deref().map(str::trim);
            Ok(PageAbout::NewAlert {
                title: title.clone(),
                description: message.clone(),
                severity_id: severity
                    .filter(|severity| !severity.is_empty())
                    .map(|severity| id_of("alert severity", severity))
                    .transpose()?,
                root_cause: None,
            })
        }
    }
}

#[cfg(test)]
#[path = "on_call_page_tests.rs"]
mod tests;
