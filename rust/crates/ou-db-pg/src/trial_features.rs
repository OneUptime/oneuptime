//! Features a trial without a card is held back from, on OneUptime Cloud.
//!
//! Some features have OneUptime's own servers connect to a host the
//! project's members name, or run code they write: database data sources and
//! what reads them (data checks, data assets, data stores), data security
//! scans, BI connections, custom code and browser monitors, workflows and
//! runbooks, custom LLM providers, and custom SMS and call providers. An
//! account costs nothing to make, so on OneUptime Cloud a project uses these
//! only once it pays (a paid plan in force, a reseller or marketplace
//! agreement, or a payment method on file; [`TrialFeatureGate::may_use`]). A
//! trial or Free project adds a card on the billing page, and the features
//! open at once.
//!
//! What is held back is making or changing such a thing, having OneUptime
//! connect to it on request (a connection test, a query or a scan), and a
//! workflow's run. What a project already has keeps its records.
//!
//! A self-hosted server (billing off) holds nothing back ([`NothingHeldBack`]).
//! OneUptime's own writes (root) and a master admin's are not asked.

use crate::{DbError, InteractionProps};
use async_trait::async_trait;
use serde_json::Value;
use std::fmt::Debug;

/// A feature a trial without a card is held back from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrialHeldBackFeature {
    /// Database data sources.
    DataSources,
    /// Data checks and reconciliations.
    DataChecks,
    /// Data assets.
    DataAssets,
    /// Data stores outside OneUptime.
    DataStores,
    /// Data security scans.
    DataSecurityScans,
    /// BI connections.
    BiConnections,
    /// Custom JavaScript and synthetic (browser) monitors.
    CustomCodeMonitors,
    /// SQL query and database monitors.
    DatabaseMonitors,
    /// JavaScript expressions in monitor criteria.
    JavaScriptCriteria,
    /// Workflows with a step that runs code or calls out.
    Workflows,
    /// Runbooks with a step that runs code or calls out.
    Runbooks,
    /// Custom LLM providers.
    LlmProviders,
    /// Custom SMS and call providers at a host the project names.
    SmsAndCallProviders,
}

impl TrialHeldBackFeature {
    /// The feature as a project is told of it.
    pub const fn noun(self) -> &'static str {
        match self {
            Self::DataSources => "data sources",
            Self::DataChecks => "data checks",
            Self::DataAssets => "data assets",
            Self::DataStores => "data stores",
            Self::DataSecurityScans => "data security scans",
            Self::BiConnections => "BI connections",
            Self::CustomCodeMonitors => "custom code and browser monitors",
            Self::DatabaseMonitors => "database and SQL query monitors",
            Self::JavaScriptCriteria => "JavaScript expressions in monitor criteria",
            Self::Workflows => "workflows",
            Self::Runbooks => "runbooks",
            Self::LlmProviders => "custom LLM providers",
            Self::SmsAndCallProviders => "custom SMS and call providers",
        }
    }

    /// What a project that does not pay is told when it uses the feature.
    pub fn held_back_message(self) -> String {
        format!(
            "Add a payment method in Project Settings > Billing and Invoices > Billing to use {}. Projects on a trial or the Free plan need a card on file for this feature.",
            self.noun()
        )
    }

    /// What a request that names no project is told.
    pub fn no_project_message(self) -> String {
        format!("A project is needed to use {}.", self.noun())
    }
}

/// Whether a project may use the held-back features.
#[async_trait]
pub trait TrialFeatureGate: Send + Sync + Debug {
    /// Whether this server holds anything back at all: OneUptime Cloud
    /// (billing on) does, a self-hosted server does not.
    fn holds_back(&self) -> bool;

    /// Whether `project_id` may use the held-back features: always when
    /// nothing is held back, otherwise once the project pays.
    async fn may_use(&self, project_id: &str) -> Result<bool, DbError>;
}

/// The gate of a server that holds nothing back (a self-hosted server).
#[derive(Debug, Default, Clone, Copy)]
pub struct NothingHeldBack;

#[async_trait]
impl TrialFeatureGate for NothingHeldBack {
    fn holds_back(&self) -> bool {
        false
    }

    async fn may_use(&self, _project_id: &str) -> Result<bool, DbError> {
        Ok(true)
    }
}

/// Refuses, with [`TrialHeldBackFeature::held_back_message`], when the
/// project may not use `feature`. Not asked of OneUptime's own writes (root,
/// or writes that skip hooks) or a master admin's, nor on a server that holds
/// nothing back. A request that names no project is refused.
pub async fn assert_may_use(
    gate: &dyn TrialFeatureGate,
    project_id: Option<&str>,
    feature: TrialHeldBackFeature,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if !gate.holds_back() || props.is_root || props.is_master_admin || props.ignore_hooks {
        return Ok(());
    }
    let Some(project_id) = project_id.map(str::trim).filter(|id| !id.is_empty()) else {
        return Err(DbError::BadData(feature.no_project_message()));
    };
    if gate.may_use(project_id).await? {
        Ok(())
    } else {
        Err(DbError::PaymentRequired(feature.held_back_message()))
    }
}

/// Whether a monitor of this type runs code the project wrote: a custom
/// JavaScript monitor's script, or a synthetic monitor's browser script.
pub fn monitor_type_runs_project_code(monitor_type: Option<&str>) -> bool {
    matches!(
        monitor_type,
        Some("Custom JavaScript Code" | "Synthetic Monitor")
    )
}

/// Whether a monitor of this type connects to a database the project names.
pub fn monitor_type_connects_to_database(monitor_type: Option<&str>) -> bool {
    matches!(monitor_type, Some("SQL Query" | "Database"))
}

/// The feature a monitor of this type is held back as, or `None` when its
/// type is not held back.
pub fn held_back_monitor_feature(monitor_type: Option<&str>) -> Option<TrialHeldBackFeature> {
    if monitor_type_runs_project_code(monitor_type) {
        Some(TrialHeldBackFeature::CustomCodeMonitors)
    } else if monitor_type_connects_to_database(monitor_type) {
        Some(TrialHeldBackFeature::DatabaseMonitors)
    } else {
        None
    }
}

/// How deep [`monitor_steps_run_javascript_expression`] looks.
const MONITOR_STEPS_MAX_DEPTH: usize = 32;

/// Whether monitor steps hold a criteria filter that checks a JavaScript
/// expression - code OneUptime's own servers run on the probe's response.
/// Looked for anywhere in the steps, as a filter can sit in any of them.
pub fn monitor_steps_run_javascript_expression(steps: &Value) -> bool {
    fn visit(value: &Value, depth: usize) -> bool {
        if depth > MONITOR_STEPS_MAX_DEPTH {
            return false;
        }
        match value {
            Value::Array(items) => items.iter().any(|item| visit(item, depth + 1)),
            Value::Object(object) => {
                object.get("checkOn").and_then(Value::as_str) == Some("JavaScript Expression")
                    || object.values().any(|item| visit(item, depth + 1))
            }
            _ => false,
        }
    }
    visit(steps, 0)
}

/// The feature a monitor (or a test of one) is held back as: by its type, or
/// by a JavaScript expression in its steps. `None` when it is not held back.
pub fn held_back_monitor_use(
    monitor_type: Option<&str>,
    monitor_steps: Option<&Value>,
) -> Option<TrialHeldBackFeature> {
    held_back_monitor_feature(monitor_type).or_else(|| {
        monitor_steps
            .is_some_and(monitor_steps_run_javascript_expression)
            .then_some(TrialHeldBackFeature::JavaScriptCriteria)
    })
}

/// Whether a runbook's steps run code or call out: any step but a Manual one
/// (a checklist) or an AI one (OneUptime AI's own). A step whose type cannot
/// be read counts as one that does; steps that are not a list run nothing.
pub fn runbook_steps_run_code(steps: Option<&Value>) -> bool {
    let Some(Value::Array(steps)) = steps else {
        return false;
    };
    steps.iter().any(|step| {
        !matches!(
            step.get("type").and_then(Value::as_str),
            Some("Manual" | "AI")
        )
    })
}

/// The workflow steps that run code or contact a host the project chose: a
/// step that takes JavaScript or a URL, sending email through an SMTP server,
/// and IRC. Triggers are not steps.
pub const WORKFLOW_COMPONENTS_THAT_CALL_OUT: &[&str] = &[
    "api-delete",
    "api-get",
    "api-get-by-id",
    "api-patch",
    "api-post",
    "api-put",
    "discord-send-message-to-channel",
    "irc-send-message-to-channel",
    "javascript",
    "javascript-check",
    "mattermost-send-message-to-channel",
    "microsoft-teams-send-message-to-channel",
    "send-email",
    "slack-send-message-to-channel",
    "zabbix-update-problem",
];

/// Whether a workflow step of this component runs code or calls out.
pub fn workflow_component_calls_out(component_id: &str) -> bool {
    WORKFLOW_COMPONENTS_THAT_CALL_OUT.contains(&component_id)
}

/// Whether a workflow's graph (`Workflow.graph`) has a step that runs code
/// or calls out.
pub fn workflow_graph_calls_out(graph: Option<&Value>) -> bool {
    let Some(Value::Array(nodes)) = graph.and_then(|graph| graph.get("nodes")) else {
        return false;
    };
    nodes.iter().any(|node| {
        node.get("data")
            .and_then(|data| data.get("metadataId"))
            .and_then(Value::as_str)
            .is_some_and(workflow_component_calls_out)
    })
}

/// The `DataStore.kind`s that are OneUptime's own record of a project's
/// telemetry (Node's `DataStoreProvider.OneUptime`): reading them connects
/// nowhere outside OneUptime.
pub const ONEUPTIME_DATA_STORE_KINDS: &[&str] = &[
    "Logs",
    "Traces",
    "Exceptions",
    "Session Replays",
    "AI Conversations",
    "Metrics",
    "Security Events",
    "Network Flows",
    "Security Address Vault",
    "Security User Vault",
];

/// Whether a store of this kind is one OneUptime's workers reach outside
/// OneUptime for, rather than OneUptime's own record of the project's
/// telemetry. A kind OneUptime does not know, or none, counts as outside.
pub fn data_store_kind_is_outside_oneuptime(kind: Option<&str>) -> bool {
    !kind.is_some_and(|kind| ONEUPTIME_DATA_STORE_KINDS.contains(&kind))
}

/// The call and SMS providers that send through a host the project names (a
/// gateway, an HTTP template, SMPP, SNPP or SIP). A cloud provider's account
/// is not one; nor is a type OneUptime does not know, which is read as
/// Twilio.
pub const CALL_AND_SMS_PROVIDERS_AT_PROJECT_HOST: &[&str] = &[
    "Gateway",
    "HTTP Template",
    "SMPP",
    "SNPP",
    "SIP Voice Gateway",
];

/// Whether a call and SMS provider of this type sends through a host the
/// project names.
pub fn call_and_sms_provider_is_at_project_host(provider_type: Option<&str>) -> bool {
    provider_type.is_some_and(|provider| CALL_AND_SMS_PROVIDERS_AT_PROJECT_HOST.contains(&provider))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A Cloud gate whose projects pay, or do not.
    #[derive(Debug)]
    struct Cloud {
        pays: bool,
        asked: AtomicUsize,
    }

    impl Cloud {
        fn paying(pays: bool) -> Self {
            Self {
                pays,
                asked: AtomicUsize::new(0),
            }
        }
    }

    #[async_trait]
    impl TrialFeatureGate for Cloud {
        fn holds_back(&self) -> bool {
            true
        }

        async fn may_use(&self, _project_id: &str) -> Result<bool, DbError> {
            self.asked.fetch_add(1, Ordering::SeqCst);
            Ok(self.pays)
        }
    }

    const PROJECT: &str = "3c4a5b6d-0000-4000-8000-000000000001";
    const PERSON: &str = "3c4a5b6d-0000-4000-8000-000000000002";

    fn person() -> InteractionProps {
        InteractionProps::for_user(PERSON, None::<String>)
    }

    #[tokio::test]
    async fn a_project_that_does_not_pay_is_told_to_add_a_card() {
        let gate = Cloud::paying(false);
        let refused = assert_may_use(
            &gate,
            Some(PROJECT),
            TrialHeldBackFeature::DataSources,
            &person(),
        )
        .await;
        assert_eq!(
            refused,
            Err(DbError::PaymentRequired(
                "Add a payment method in Project Settings > Billing and Invoices > Billing to use data sources. Projects on a trial or the Free plan need a card on file for this feature.".to_string()
            ))
        );
    }

    #[tokio::test]
    async fn a_project_that_pays_uses_the_feature() {
        let gate = Cloud::paying(true);
        assert_eq!(
            assert_may_use(
                &gate,
                Some(PROJECT),
                TrialHeldBackFeature::Workflows,
                &person()
            )
            .await,
            Ok(())
        );
    }

    #[tokio::test]
    async fn oneuptimes_own_writes_and_a_master_admins_are_not_asked() {
        let gate = Cloud::paying(false);
        let mut skipping_hooks = person();
        skipping_hooks.ignore_hooks = true;
        for props in [
            InteractionProps::root(),
            InteractionProps::master_admin(Some(PERSON)),
            skipping_hooks,
        ] {
            assert_eq!(
                assert_may_use(&gate, None, TrialHeldBackFeature::Runbooks, &props).await,
                Ok(())
            );
        }
        assert_eq!(gate.asked.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_request_without_a_project_is_refused_on_oneuptime_cloud_only() {
        let refused = assert_may_use(
            &Cloud::paying(true),
            Some("  "),
            TrialHeldBackFeature::LlmProviders,
            &person(),
        )
        .await;
        assert_eq!(
            refused,
            Err(DbError::BadData(
                "A project is needed to use custom LLM providers.".to_string()
            ))
        );
        assert_eq!(
            assert_may_use(
                &NothingHeldBack,
                None,
                TrialHeldBackFeature::LlmProviders,
                &person()
            )
            .await,
            Ok(())
        );
    }

    #[test]
    fn monitors_that_run_code_or_reach_a_database_are_held_back_by_type() {
        assert_eq!(
            held_back_monitor_use(Some("Custom JavaScript Code"), None),
            Some(TrialHeldBackFeature::CustomCodeMonitors)
        );
        assert_eq!(
            held_back_monitor_use(Some("Synthetic Monitor"), None),
            Some(TrialHeldBackFeature::CustomCodeMonitors)
        );
        assert_eq!(
            held_back_monitor_use(Some("SQL Query"), None),
            Some(TrialHeldBackFeature::DatabaseMonitors)
        );
        assert_eq!(
            held_back_monitor_use(Some("Database"), None),
            Some(TrialHeldBackFeature::DatabaseMonitors)
        );
        for other in [Some("Website"), Some("API"), Some("Manual"), None] {
            assert_eq!(held_back_monitor_use(other, None), None, "{other:?}");
        }
    }

    #[test]
    fn a_javascript_expression_anywhere_in_the_steps_is_held_back() {
        let steps = json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [{
                    "_type": "MonitorStep",
                    "value": {
                        "monitorCriteria": {
                            "value": {
                                "monitorCriteriaInstanceArray": [{
                                    "value": {
                                        "filters": [
                                            {"checkOn": "Response Status Code", "value": 200},
                                            {"checkOn": "JavaScript Expression", "value": "1"}
                                        ]
                                    }
                                }]
                            }
                        }
                    }
                }]
            }
        });
        assert!(monitor_steps_run_javascript_expression(&steps));
        assert_eq!(
            held_back_monitor_use(Some("Website"), Some(&steps)),
            Some(TrialHeldBackFeature::JavaScriptCriteria)
        );
        let plain = json!({"value": {"filters": [{"checkOn": "Response Status Code"}]}});
        assert!(!monitor_steps_run_javascript_expression(&plain));
        assert_eq!(held_back_monitor_use(Some("Website"), Some(&plain)), None);
    }

    #[test]
    fn steps_nested_past_the_limit_are_not_followed() {
        let mut deep = json!({"checkOn": "JavaScript Expression"});
        for _ in 0..40 {
            deep = json!([deep]);
        }
        assert!(!monitor_steps_run_javascript_expression(&deep));
    }

    #[test]
    fn a_runbook_of_manual_and_ai_steps_runs_no_code() {
        assert!(!runbook_steps_run_code(Some(&json!([
            {"type": "Manual"},
            {"type": "AI"}
        ]))));
        assert!(!runbook_steps_run_code(Some(&json!([]))));
        assert!(!runbook_steps_run_code(Some(&json!({"type": "Bash"}))));
        assert!(!runbook_steps_run_code(None));
        assert!(runbook_steps_run_code(Some(&json!([
            {"type": "Manual"},
            {"type": "HTTP Request"}
        ]))));
        assert!(runbook_steps_run_code(Some(&json!([{"title": "no type"}]))));
    }

    #[test]
    fn a_workflow_with_a_step_that_calls_out_is_held_back() {
        let graph = |component: &str| {
            json!({"nodes": [
                {"data": {"metadataId": "webhook"}},
                {"data": {"metadataId": component}}
            ]})
        };
        for component in WORKFLOW_COMPONENTS_THAT_CALL_OUT {
            assert!(
                workflow_graph_calls_out(Some(&graph(component))),
                "{component}"
            );
        }
        assert!(!workflow_graph_calls_out(Some(&graph("log"))));
        assert!(!workflow_graph_calls_out(Some(&json!({"nodes": "none"}))));
        assert!(!workflow_graph_calls_out(None));
    }

    #[test]
    fn oneuptimes_own_stores_are_not_outside_oneuptime() {
        for kind in ONEUPTIME_DATA_STORE_KINDS {
            assert!(!data_store_kind_is_outside_oneuptime(Some(kind)), "{kind}");
        }
        for kind in [
            Some("PostgreSQL"),
            Some("AWS S3 Bucket"),
            Some("Unknown"),
            None,
        ] {
            assert!(data_store_kind_is_outside_oneuptime(kind), "{kind:?}");
        }
    }

    #[test]
    fn only_providers_at_a_host_the_project_names_are_held_back() {
        for provider in CALL_AND_SMS_PROVIDERS_AT_PROJECT_HOST {
            assert!(call_and_sms_provider_is_at_project_host(Some(provider)));
        }
        for provider in [Some("Twilio"), Some("Unknown"), None] {
            assert!(
                !call_and_sms_provider_is_at_project_host(provider),
                "{provider:?}"
            );
        }
    }
}
