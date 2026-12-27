//! OneUptime Cloud's rule for a project on a trial (`ou_db_pg::trial_features`), where the project
//! has no card on file.

use ou_db_pg::trial_features::TrialFeatureGate;
use ou_db_pg::DbError;

/// The gate that holds such a project back.
#[derive(Debug)]
pub struct NoCardOnFile;

#[async_trait::async_trait]
impl TrialFeatureGate for NoCardOnFile {
    fn holds_back(&self) -> bool {
        true
    }

    async fn may_use(&self, _project_id: &str) -> Result<bool, DbError> {
        Ok(false)
    }
}

/// What the project is told of `feature`.
pub fn add_a_card(feature: &str) -> String {
    format!("Add a payment method in Project Settings > Billing and Invoices > Billing to use {feature}. Projects on a trial or the Free plan need a card on file for this feature.")
}
