//! What OneUptime AI changes in Data Security when somebody asks for it: it presses the buttons
//! of a finding, an issue, a store, a rule's form or a proposal, as the person who asked.
//!
//! What each action is called, takes and needs is written here. What it does, and what its card
//! says of it, is the code behind the buttons. This crate cannot reach that code, so the server
//! hands it in ([`install_data_security_buttons`]).

mod definitions;

pub(crate) use definitions::{DRAFT_RULE_DESCRIPTION, QUERY_PROPOSALS_DESCRIPTION};

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{InteractionProps, PgService};
use serde_json::{Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::setup_actions::words::{CardWords, Sentence};
use crate::setup_actions::{
    create_permissions, delete_permissions, read_permissions, update_permissions, ActionFailure,
    ActionResult, Prepared, SetupAction, SetupActionContext, SetupRefusal,
};

/// Said where the server was started without Data Security's own code.
pub(crate) const NOT_SERVED: &str = "Data Security cannot be asked here.";

/// Who may add a scrub rule, of whichever kind of telemetry the finding is in.
const SCRUB_PERMISSIONS: [&str; 5] = [
    "ProjectOwner",
    "ProjectAdmin",
    "CreateProjectLogScrubRule",
    "CreateProjectTraceScrubRule",
    "CreateProjectMetricPipelineRule",
];

/// Who may change an issue.
const ISSUE_PERMISSIONS: [&str; 5] = [
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "EditDataSecurityIssue",
];

/// Who may change a store through its cloud.
const RESPOND_PERMISSIONS: [&str; 5] = [
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "EditDataStore",
];

/// For whom a button is pressed, and what it is pressed with.
#[derive(Debug, Clone, Copy)]
pub struct PressedBy<'a> {
    /// The project.
    pub project_id: Uuid,
    /// The person, with their permissions.
    pub props: &'a InteractionProps,
    /// The records' service, with its hooks.
    pub service: &'a Arc<PgService>,
    /// The database.
    pub pool: &'a PgPool,
}

impl<'a> PressedBy<'a> {
    fn of(ctx: &'a SetupActionContext) -> Self {
        Self {
            project_id: ctx.project_id,
            props: &ctx.props,
            service: &ctx.service,
            pool: &ctx.pool,
        }
    }
}

/// The code behind Data Security's buttons, by the names of the actions.
#[async_trait]
pub trait DataSecurityButtons: Send + Sync + std::fmt::Debug {
    /// The title of an action's card, by its arguments alone.
    fn title(&self, action: &str, args: &Map<String, Value>) -> Sentence;
    /// Whether an action asks the person first in every permission mode, by its arguments and
    /// what its card says.
    fn asks_in_every_mode(
        &self,
        action: &str,
        args: &Map<String, Value>,
        words: &CardWords,
    ) -> bool;
    /// The arguments an action runs with once it is approved, and what its card says.
    async fn prepare(&self, action: &str, args: Map<String, Value>, by: PressedBy<'_>) -> Prepared;
    /// Why an action cannot be done now; the person is then not asked for it.
    async fn check(
        &self,
        action: &str,
        args: &Map<String, Value>,
        by: PressedBy<'_>,
    ) -> Option<SetupRefusal>;
    /// Does an action, or answers one of the two reads beside them: the rule drafted from a
    /// sentence, and what OneUptime AI proposes.
    async fn run(
        &self,
        action: &str,
        args: &Map<String, Value>,
        by: PressedBy<'_>,
    ) -> Result<ActionResult, ActionFailure>;
}

static BUTTONS: OnceLock<Arc<dyn DataSecurityButtons>> = OnceLock::new();

/// Hands in the code behind the buttons, once for the process; a second one is not taken.
pub fn install_data_security_buttons(buttons: Arc<dyn DataSecurityButtons>) {
    if BUTTONS.set(buttons).is_err() {
        tracing::debug!("Data Security's buttons were handed in already");
    }
}

/// The code behind the buttons, once the server handed it in.
pub fn data_security_buttons() -> Option<&'static dyn DataSecurityButtons> {
    BUTTONS.get().map(AsRef::as_ref)
}

/// One change in Data Security.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DataSecurityAction {
    ScrubFinding,
    JudgeFinding,
    ChangeIssue,
    SetOwners,
    SaveRule,
    /// Changes a store through its cloud.
    Respond,
    /// Has OneUptime AI open a pull request.
    FixWithAi,
    DecideProposal,
}

/// Every one, in the order the model is offered them.
pub(crate) static DATA_SECURITY_ACTIONS: [DataSecurityAction; 8] = [
    DataSecurityAction::ScrubFinding,
    DataSecurityAction::JudgeFinding,
    DataSecurityAction::ChangeIssue,
    DataSecurityAction::SetOwners,
    DataSecurityAction::SaveRule,
    DataSecurityAction::Respond,
    DataSecurityAction::FixWithAi,
    DataSecurityAction::DecideProposal,
];

/// The one the model calls by this name.
pub fn data_security_action(name: &str) -> Option<&'static dyn SetupAction> {
    DATA_SECURITY_ACTIONS
        .iter()
        .find(|action| action.name() == name)
        .map(|action| action as &dyn SetupAction)
}

/// What lets one do any of `changes`: one permission is enough here, and each change asks for
/// its own when it is made.
fn any_of(changes: impl IntoIterator<Item = Vec<&'static str>>) -> Vec<&'static str> {
    let mut permissions: Vec<&'static str> = Vec::new();
    for permission in changes.into_iter().flatten() {
        if !permissions.contains(&permission) {
            permissions.push(permission);
        }
    }
    permissions
}

#[async_trait]
impl SetupAction for DataSecurityAction {
    fn name(&self) -> &'static str {
        match self {
            Self::ScrubFinding => "scrub_data_security_finding",
            Self::JudgeFinding => "judge_data_security_finding",
            Self::ChangeIssue => "change_data_security_issue",
            Self::SetOwners => "set_data_store_owners",
            Self::SaveRule => "save_data_security_rule",
            Self::Respond => "respond_on_data_store",
            Self::FixWithAi => "fix_data_security_issue_with_ai",
            Self::DecideProposal => "decide_data_security_proposal",
        }
    }

    fn description(&self) -> &'static str {
        definitions::description(*self)
    }

    fn input_schema(&self) -> Value {
        definitions::input_schema(*self)
    }

    fn required_permission_groups(&self, _args: &Map<String, Value>) -> Vec<Vec<&'static str>> {
        vec![match self {
            Self::ScrubFinding => SCRUB_PERMISSIONS.to_vec(),
            Self::JudgeFinding => update_permissions("DataStoreFinding"),
            Self::ChangeIssue | Self::FixWithAi => ISSUE_PERMISSIONS.to_vec(),
            Self::SetOwners => any_of([
                create_permissions("DataStoreOwnerUser"),
                create_permissions("DataStoreOwnerTeam"),
                delete_permissions("DataStoreOwnerUser"),
                delete_permissions("DataStoreOwnerTeam"),
            ]),
            Self::SaveRule => any_of([
                create_permissions("DataSecurityResidencyRule"),
                create_permissions("DataStoreOwnerRule"),
                create_permissions("DataStoreLabelRule"),
            ]),
            Self::Respond => RESPOND_PERMISSIONS.to_vec(),
            Self::DecideProposal => read_permissions("DataSecurityAiProposal"),
        }]
    }

    fn products(&self) -> &'static [ProductKey] {
        match self {
            Self::FixWithAi => &[ProductKey::DataSecurity, ProductKey::Code],
            _ => &[ProductKey::DataSecurity],
        }
    }

    fn plan_order(&self) -> u32 {
        u32::MAX
    }

    fn is_setup_action(&self) -> bool {
        false
    }

    fn takes_only_its_schema(&self) -> bool {
        true
    }

    fn asks_in_every_mode(&self, args: &Map<String, Value>, words: &CardWords) -> bool {
        data_security_buttons()
            .is_none_or(|buttons| buttons.asks_in_every_mode(self.name(), args, words))
    }

    fn title(&self, args: &Map<String, Value>) -> Sentence {
        data_security_buttons().map_or_else(
            || Sentence::plain(self.name()),
            |buttons| buttons.title(self.name(), args),
        )
    }

    async fn prepare(&self, args: Map<String, Value>, ctx: &SetupActionContext) -> Prepared {
        match data_security_buttons() {
            Some(buttons) => buttons.prepare(self.name(), args, PressedBy::of(ctx)).await,
            None => Prepared {
                arguments: args,
                ..Prepared::default()
            },
        }
    }

    async fn check(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Option<SetupRefusal> {
        match data_security_buttons() {
            Some(buttons) => buttons.check(self.name(), args, PressedBy::of(ctx)).await,
            None => Some(SetupRefusal::told(NOT_SERVED)),
        }
    }

    async fn execute(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Result<ActionResult, ActionFailure> {
        match data_security_buttons() {
            Some(buttons) => buttons.run(self.name(), args, PressedBy::of(ctx)).await,
            None => Err(ActionFailure::Failed(NOT_SERVED.to_string())),
        }
    }
}

#[cfg(test)]
#[path = "data_security_actions_tests.rs"]
mod tests;
