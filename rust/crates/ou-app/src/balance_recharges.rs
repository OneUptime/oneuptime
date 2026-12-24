//! Recharging the projects' balances, on a server that bills them: SMS and call balance
//! ([`SmsOrCallAutoRecharge`]) and AI credits ([`AiBilling`]).
//!
//! Each balance is recharged by one part of the server, whoever asks for it: a message or an AI
//! call that finds the balance low, somebody who recharges it by hand, and somebody who saves
//! Auto Recharge. They wait for one another, so the card is charged once (#15626, #17139).

use std::sync::Arc;

use async_trait::async_trait;
use ou_ai::billing::AiBilling;
use ou_billing::BillingProvider;
use ou_db_pg::DbError;
use ou_domain_core::billing_projects::BalanceRecharges;
use ou_notifications::project_messaging::{register_auto_recharge_handler, AutoRechargeHandler};
use ou_notifications::slack::SlackClient;
use ou_notifications::sms_or_call_auto_recharge::{AutoRechargeChange, SmsOrCallAutoRecharge};
use uuid::Uuid;

use crate::features::WiringParts;

/// What recharges the projects' balances for whoever asked.
#[derive(Debug)]
pub struct ServerBalanceRecharges {
    sms_or_call: Arc<SmsOrCallAutoRecharge>,
    ai: AiBilling,
}

impl ServerBalanceRecharges {
    /// SMS and call balance recharged through `sms_or_call`, AI credits through `ai`.
    pub fn new(sms_or_call: Arc<SmsOrCallAutoRecharge>, ai: AiBilling) -> Self {
        Self { sms_or_call, ai }
    }
}

#[async_trait]
impl BalanceRecharges for ServerBalanceRecharges {
    async fn recharge_sms_or_call(
        &self,
        project_id: Uuid,
        amount_in_usd: f64,
    ) -> Result<(), DbError> {
        self.sms_or_call
            .recharge_balance(project_id, amount_in_usd)
            .await
            .map(drop)
    }

    async fn recharge_sms_or_call_as_saved(
        &self,
        project_id: Uuid,
        change: &AutoRechargeChange,
    ) -> Result<(), DbError> {
        self.sms_or_call
            .recharge_as_saved(project_id, change)
            .await
            .map(drop)
    }

    async fn recharge_ai_as_saved(
        &self,
        project_id: Uuid,
        change: &AutoRechargeChange,
    ) -> Result<(), DbError> {
        let change = ou_ai::billing::AutoRechargeChange {
            enable_auto_recharge_ai_balance: true,
            auto_ai_recharge_by_balance_in_usd: change.recharge_by_in_usd.map(i64::from),
            auto_recharge_ai_when_current_balance_falls_in_usd: change
                .when_balance_falls_to_in_usd
                .map(i64::from),
            // Saving it is somebody trying the card on purpose.
            ignore_recent_failure: true,
        };
        self.ai
            .recharge_if_balance_is_low(project_id, Some(&change))
            .await
            .map(drop)
    }
}

/// Puts what recharges the balances of `parts`' projects where it is asked for, with `ai` what
/// charges AI credits: there is one only where the server bills its projects and has a payment
/// provider to charge. Every message paid from a project's SMS and call balance asks it first, and
/// so do the project's hooks and the core routes, for whoever asks by hand.
pub(crate) fn install(parts: WiringParts<'_>, ai: &AiBilling) {
    let provider = match crate::billing_enabled(parts.env) {
        true => parts.billing_provider(),
        false => None,
    };
    let recharges = provider.map(|provider| {
        let sms_or_call = Arc::new(sms_or_call_auto_recharge(parts, provider));
        register_auto_recharge_handler(Some(
            Arc::clone(&sms_or_call) as Arc<dyn AutoRechargeHandler>
        ));
        Arc::new(ServerBalanceRecharges::new(sms_or_call, ai.clone())) as Arc<dyn BalanceRecharges>
    });
    parts.database.balance_recharges().fill(recharges);
}

/// SMS and call balance, charged through `provider`: the recharge lock and the memory of a failed
/// charge in the shared cache, the owners told through the server's mail, and the operator's
/// Slack channel (`NOTIFICATION_SLACK_WEBHOOK_ON_SUBSCRIPTION_UPDATE`) of every refill.
fn sms_or_call_auto_recharge(
    parts: WiringParts<'_>,
    provider: Arc<dyn BillingProvider>,
) -> SmsOrCallAutoRecharge {
    let datastores = parts.datastores;
    let mail = Arc::new(crate::mail::mail_service(
        parts.config,
        parts.env,
        parts.database,
        Some(datastores.cache_backend()),
    ));
    SmsOrCallAutoRecharge::new(
        datastores.postgres.clone(),
        parts.database.service(),
        provider,
        datastores.cache_backend(),
        datastores.distributed_lock(),
        datastores.atomic_cache(),
    )
    .with_owner_mail(mail)
    .with_operator_slack(
        Arc::new(SlackClient::default()),
        parts
            .env
            .get_non_empty("NOTIFICATION_SLACK_WEBHOOK_ON_SUBSCRIPTION_UPDATE"),
    )
}

#[cfg(test)]
#[path = "balance_recharges_tests.rs"]
mod tests;
