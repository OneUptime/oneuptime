//! What a person may read and change of the records the AI routes act on, as Node's routes ask
//! it: the record read through the service with the person's own permissions - its table's read
//! or update permissions, labels, blocks and private records included - in the project the
//! request is in (`viewerProps`: `isMultiTenantRequest` off), never a list of permissions any one
//! of which would open every AI route.

use ou_db_pg::record_privacy::kind_of;
use ou_db_pg::{DatabaseRequestType, DbError, InteractionProps, PgService};
use serde_json::{Map, Value};
use std::sync::Arc;
use uuid::Uuid;

use crate::ai_rules::RuleEntity;
use crate::hooks::table;
use crate::investigation_card::{bad_data, CardError};
use crate::pipelines::{holds_any_permission, AiState};
use crate::AiError;

/// A person signed in, pinned to the project the request is in, with the service that says what
/// their permissions reach.
pub(crate) struct Viewer {
    service: Arc<PgService>,
    props: InteractionProps,
    project_id: String,
}

/// An incident or an alert a route acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Signal {
    /// An incident.
    Incident(Uuid),
    /// An alert.
    Alert(Uuid),
}

impl Signal {
    /// Its table.
    pub(crate) const fn table(self) -> &'static str {
        match self {
            Self::Incident(_) => "Incident",
            Self::Alert(_) => "Alert",
        }
    }

    /// Its id.
    pub(crate) const fn id(self) -> Uuid {
        match self {
            Self::Incident(id) | Self::Alert(id) => id,
        }
    }

    /// Its kind, as OneUptime AI's rules name it.
    pub(crate) const fn entity(self) -> RuleEntity {
        match self {
            Self::Incident(_) => RuleEntity::Incident,
            Self::Alert(_) => RuleEntity::Alert,
        }
    }

    /// Node's word for it in a sentence: `incident`, `alert`.
    pub(crate) const fn word(self) -> &'static str {
        match self {
            Self::Incident(_) => "incident",
            Self::Alert(_) => "alert",
        }
    }

    /// `Incident not found (or you do not have access to it).`
    pub(crate) fn not_found(self) -> String {
        let noun = match self {
            Self::Incident(_) => "Incident",
            Self::Alert(_) => "Alert",
        };
        format!("{noun} not found (or you do not have access to it).")
    }
}

/// Whether `error` says the person may not, rather than that nobody could tell.
pub(crate) fn is_a_no(error: &DbError) -> bool {
    matches!(
        error,
        DbError::NotAuthorized(_)
            | DbError::NotAuthenticated(_)
            | DbError::NotFound(_)
            | DbError::Forbidden(_)
            | DbError::SsoRequired(_)
    )
}

/// Whether the model service refused the read under RBAC/plan/SSO enforcement.
pub(crate) fn is_rbac_refusal(error: &DbError) -> bool {
    matches!(
        error,
        DbError::NotAuthorized(_)
            | DbError::Forbidden(_)
            | DbError::NotAuthenticated(_)
            | DbError::PaymentRequired(_)
            | DbError::SsoRequired(_)
    )
}

impl Viewer {
    /// The person `caller` names, in `project_id`: `None` where no person is signed in (a router
    /// that asks nobody to sign in, as some tests mount one) or the AI store is not on
    /// PostgreSQL, where nothing reads a record with a person's permissions.
    pub(crate) fn of(
        state: &AiState,
        caller: Option<&InteractionProps>,
        project_id: &str,
    ) -> Option<Self> {
        let props = caller?;
        let service = state.pipeline_store.pg_service()?;
        Some(Self {
            service,
            props: InteractionProps {
                tenant_id: Some(project_id.to_string()),
                is_multi_tenant_request: false,
                ..props.clone()
            },
            project_id: project_id.to_string(),
        })
    }

    /// Whether the person may do everything everywhere (root, a master admin).
    fn may_do_everything(&self) -> bool {
        self.props.is_root || self.props.is_master_admin
    }

    /// Whether they read the row `id` of `table` in this project (`findOneById` with their props).
    pub(crate) async fn reads(&self, table_name: &str, id: Uuid) -> Result<bool, AiError> {
        match self.finds(table_name, id).await {
            Ok(is_found) => Ok(is_found),
            Err(error) if is_a_no(&error) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// [`Self::reads`], refused in the permission layer's own words when they may read none of
    /// the table's rows.
    async fn finds(&self, table_name: &str, id: Uuid) -> Result<bool, DbError> {
        let select = Map::from_iter(
            ["_id", "projectId"]
                .into_iter()
                .map(|column| (column.to_string(), Value::Bool(true))),
        );
        let row = self
            .service
            .find_one_by_id(table(table_name)?, id, Some(&select), &self.props)
            .await?;
        Ok(row.is_some_and(|row| self.is_this_project(row.get("projectId"))))
    }

    /// Whether an update of the row `id` of `table` they made would change it
    /// (`findOneUpdatableById` with their props).
    pub(crate) async fn may_update(&self, table_name: &str, id: Uuid) -> Result<bool, AiError> {
        let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        let found = self
            .service
            .find_one_updatable_by_id(table(table_name)?, id, &select, &self.props)
            .await;
        match found {
            Ok(row) => Ok(row.is_some()),
            Err(error) if is_a_no(&error) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// Refuses unless they read `signal` in this project, in Node's words.
    pub(crate) async fn assert_reads(&self, signal: Signal) -> Result<(), AiError> {
        if self.reads(signal.table(), signal.id()).await? {
            Ok(())
        } else {
            Err(AiError::BadData(signal.not_found()))
        }
    }

    /// Refuses `Page now` on `signal` unless they read it, may page on-call policies in its
    /// project, and reach it when it is private (Node's `AiFirstResponderAPI`: the record read
    /// with their props, `OnCallDutyPolicyExecutionLog`'s create permissions, and
    /// `PrivateRecordWriteCheck`).
    pub(crate) async fn assert_may_page_now(&self, signal: Signal) -> Result<(), AiError> {
        self.assert_reads(signal).await?;
        if self.may_do_everything() {
            return Ok(());
        }
        let pages = table("OnCallDutyPolicyExecutionLog")?;
        if !holds_any_permission(&self.props, &self.project_id, pages.create_permissions()) {
            return Err(AiError::NotAuthorized(PAGE_NOW_REFUSED_MESSAGE.to_string()));
        }
        let Some(kind) = kind_of(signal.table()) else {
            return Ok(());
        };
        let is_reached = self
            .service
            .private_record_reached(
                pages,
                DatabaseRequestType::Create,
                signal.id(),
                kind,
                &self.props,
            )
            .await?;
        if is_reached {
            return Ok(());
        }
        Err(AiError::NotAuthorized(format!(
            "You do not have permission to {PAGE_NOW_ACTION}. This {} is private, so it is changed only with the permissions of the teams that own it and of the people named as its owners, and none of them lets you do this. Ask a Project Admin to give one of the teams that own it this permission, or to add you as an owner.",
            kind.noun
        )))
    }

    /// Refuses Try again on `signal` unless they read it in this project and may change it
    /// (`findTryAgainSubject`), in Node's words. Whether they may change it is a no when it could
    /// not be told, as in Node.
    pub(crate) async fn assert_may_try_again(&self, signal: Signal) -> Result<(), CardError> {
        if !self.finds(signal.table(), signal.id()).await? {
            return Err(bad_data(signal.not_found()));
        }
        match self.may_change(signal).await {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(error) => tracing::warn!(
                project_id = %self.project_id,
                "AI: could not tell whether somebody may change the {} {}: {error}",
                signal.word(),
                signal.id()
            ),
        }
        Err(CardError::NotAuthorized(format!(
            "You do not have permission to change this {}, so you cannot ask OneUptime AI to try fixing it again.",
            signal.word()
        )))
    }

    /// Whether the person reads `signal` and may change it (`canViewerChangeSubject`).
    pub(crate) async fn may_change(&self, signal: Signal) -> Result<bool, AiError> {
        self.may_update(signal.table(), signal.id()).await
    }

    /// Refuses unless they read the fix `id` in this project (`findRoundForViewer`,
    /// `findAccessibleSuggestion`), in Node's words.
    pub(crate) async fn assert_reads_fix(&self, id: Uuid) -> Result<(), AiError> {
        if self.reads("AutoRemediationSuggestion", id).await? {
            Ok(())
        } else {
            Err(AiError::BadData(FIX_NOT_FOUND_MESSAGE.to_string()))
        }
    }

    /// Whether `project` is the project the request is in.
    fn is_this_project(&self, project: Option<&Value>) -> bool {
        project
            .and_then(Value::as_str)
            .is_some_and(|project| project.eq_ignore_ascii_case(&self.project_id))
    }
}

/// What somebody who may not page on-call policies is told (`PAGE_NOW_REFUSED_MESSAGE`).
pub(crate) const PAGE_NOW_REFUSED_MESSAGE: &str =
    "You need permission to page on-call policies to page now.";

/// What a private record's refusal of `Page now` names (`PAGE_NOW_ACTION`).
const PAGE_NOW_ACTION: &str = "page now";

/// What somebody who does not read a fix is told (`findRoundForViewer`).
pub(crate) const FIX_NOT_FOUND_MESSAGE: &str =
    "Auto-remediation suggestion not found (or you do not have access to it).";
