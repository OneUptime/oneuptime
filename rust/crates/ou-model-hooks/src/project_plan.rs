//! What a project pays for and sends, as far as a create in it asks (Node's
//! `ProjectService.getCurrentPlan` and `isSMSNotificationsEnabled`).

use crate::service_references::table_named;
use ou_billing::is_subscription_active;
use ou_db_pg::{DbError, HookContext, InteractionProps, PlanType};
use serde_json::{Map, Value};
use uuid::Uuid;

/// Who may turn a notification channel of a project on, and where (`getWhoCanTurnOnSentence`).
pub(crate) const WHO_MAY_TURN_IT_ON: &str = "A Project Owner, a Billing Admin or someone with Manage Billing can turn it on in Project Settings > Notifications > Notification Channels.";

const COLUMNS: [&str; 5] = [
    "isBlocked",
    "planName",
    "paymentProviderSubscriptionStatus",
    "paymentProviderMeteredSubscriptionStatus",
    "enableSmsNotifications",
];

/// A project's standing.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ProjectPlan {
    pub(crate) is_blocked: bool,
    pub(crate) is_free: bool,
    /// Its subscription or its metered one has ended, or never began. One whose payment is
    /// being tried again has not: the project is served as before meanwhile.
    pub(crate) is_unpaid: bool,
    pub(crate) sends_sms: bool,
}

impl ProjectPlan {
    /// The standing of the project `id`, as it is saved now.
    pub(crate) async fn read(ctx: HookContext<'_>, id: Uuid) -> Result<Self, DbError> {
        let select: Map<String, Value> = COLUMNS
            .iter()
            .map(|column| ((*column).to_string(), Value::Bool(true)))
            .collect();
        let project = ctx
            .service
            .find_one_by_id(
                table_named("Project")?,
                id,
                Some(&select),
                &InteractionProps::root_no_hooks(),
            )
            .await?
            .ok_or_else(|| {
                DbError::BadData(format!(
                    "Project {id} is not on this server any more, so nothing was changed or charged."
                ))
            })?;
        let is_on = |column: &str| project.get(column).and_then(Value::as_bool) == Some(true);
        let text = |column: &str| project.get(column).and_then(Value::as_str);
        Ok(Self {
            is_blocked: is_on("isBlocked"),
            is_free: text("planName").and_then(PlanType::parse) == Some(PlanType::Free),
            is_unpaid: !is_subscription_active(text("paymentProviderSubscriptionStatus"))
                || !is_subscription_active(text("paymentProviderMeteredSubscriptionStatus")),
            sends_sms: is_on("enableSmsNotifications"),
        })
    }
}
