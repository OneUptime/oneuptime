//! The model hooks that hold a trial without a card back from the features
//! that connect out or run code (`ou_db_pg::trial_features`), on OneUptime
//! Cloud: making or changing a data source, data check, data asset, data
//! store outside OneUptime, data security setting, BI connection, custom LLM
//! provider, SMS or call provider at a host the project names, a monitor that
//! runs code or connects to a database or a template of one, a runbook or
//! workflow with a step that runs code or calls out.
//!
//! Registered only where billing is on ([`register_trial_feature_hooks`]); a
//! self-hosted server holds nothing back. OneUptime's own writes (root) and a
//! master admin's are not asked (`ou_db_pg::trial_features::assert_may_use`).

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use ou_db_pg::trial_features::{
    assert_may_use, call_and_sms_provider_is_at_project_host, data_store_kind_is_outside_oneuptime,
    held_back_monitor_feature, held_back_monitor_use, runbook_steps_run_code,
    workflow_graph_calls_out, TrialFeatureGate, TrialHeldBackFeature,
};
use ou_db_pg::{
    CreateBy, DbError, HookContext, HookRegistryError, InteractionProps, ModelHooks, OnCreate,
    OnUpdate, PgHookRegistry, UpdateBy,
};
use serde_json::{Map, Value};

/// The project a create is for: the request's tenant, else the row's own
/// `projectId`.
fn creating_project(create_by: &CreateBy) -> Option<String> {
    create_by.props.normalized_tenant_id().or_else(|| {
        create_by
            .data
            .get("projectId")
            .and_then(ou_db_pg::relation_id::read)
    })
}

/// The project an update is for: the request's tenant, as Node reads it.
fn updating_project(props: &InteractionProps) -> Option<String> {
    props.normalized_tenant_id()
}

/// Whether the hooks have nothing to ask: OneUptime's own writes, a master
/// admin's, or a server that holds nothing back.
fn not_asked(gate: &dyn TrialFeatureGate, props: &InteractionProps) -> bool {
    !gate.holds_back() || props.is_root || props.is_master_admin || props.ignore_hooks
}

fn select_of(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect()
}

/// A table every write of which is held back: a create (when `on_create`)
/// and any update.
#[derive(Debug, Clone)]
struct HeldBackTableHooks {
    gate: Arc<dyn TrialFeatureGate>,
    feature: TrialHeldBackFeature,
    on_create: bool,
}

#[async_trait]
impl ModelHooks for HeldBackTableHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if self.on_create {
            assert_may_use(
                self.gate.as_ref(),
                creating_project(&create_by).as_deref(),
                self.feature,
                &create_by.props,
            )
            .await?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        assert_may_use(
            self.gate.as_ref(),
            updating_project(&update_by.props).as_deref(),
            self.feature,
            &update_by.props,
        )
        .await?;
        Ok(OnUpdate::new(update_by))
    }
}

/// `DataStore`: a store outside OneUptime - a database, a cloud account, an
/// object store - is held back; OneUptime's own record of the project's
/// telemetry is not.
#[derive(Debug, Clone)]
struct DataStoreTrialHooks {
    gate: Arc<dyn TrialFeatureGate>,
}

#[async_trait]
impl ModelHooks for DataStoreTrialHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if data_store_kind_is_outside_oneuptime(create_by.data.get("kind").and_then(Value::as_str))
        {
            assert_may_use(
                self.gate.as_ref(),
                creating_project(&create_by).as_deref(),
                TrialHeldBackFeature::DataStores,
                &create_by.props,
            )
            .await?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if not_asked(self.gate.as_ref(), &update_by.props) {
            return Ok(OnUpdate::new(update_by));
        }
        // It moves a store to a kind outside OneUptime, or writes one that is.
        let moves_outside = update_by
            .data
            .get("kind")
            .is_some_and(|kind| data_store_kind_is_outside_oneuptime(kind.as_str()));
        let reaches_outside = moves_outside || {
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(
                    ctx.table,
                    &mut update_by,
                    &select_of(&["_id", "kind"]),
                )
                .await?;
            rows.iter().any(|row| {
                data_store_kind_is_outside_oneuptime(row.get("kind").and_then(Value::as_str))
            })
        };
        if reaches_outside {
            assert_may_use(
                self.gate.as_ref(),
                updating_project(&update_by.props).as_deref(),
                TrialHeldBackFeature::DataStores,
                &update_by.props,
            )
            .await?;
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// `ProjectCallSMSConfig`: a provider at a host the project names (a gateway,
/// an HTTP template, SMPP, SNPP or SIP) is held back; a cloud provider's
/// account is not.
#[derive(Debug, Clone)]
struct CallSmsProviderTrialHooks {
    gate: Arc<dyn TrialFeatureGate>,
}

#[async_trait]
impl ModelHooks for CallSmsProviderTrialHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if call_and_sms_provider_is_at_project_host(
            create_by.data.get("providerType").and_then(Value::as_str),
        ) {
            assert_may_use(
                self.gate.as_ref(),
                creating_project(&create_by).as_deref(),
                TrialHeldBackFeature::SmsAndCallProviders,
                &create_by.props,
            )
            .await?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let touches_provider = [
            "providerType",
            "providerConfig",
            "providerSecrets",
            "usedFor",
        ]
        .iter()
        .any(|column| update_by.data.contains_key(*column));
        if !touches_provider || not_asked(self.gate.as_ref(), &update_by.props) {
            return Ok(OnUpdate::new(update_by));
        }
        // The provider written, else each row's own.
        let written_type: Option<Option<String>> = update_by
            .data
            .get("providerType")
            .map(|written| written.as_str().map(str::to_string));
        let at_project_host = match written_type {
            Some(written) => call_and_sms_provider_is_at_project_host(written.as_deref()),
            None => {
                let rows = ctx
                    .service
                    .find_rows_and_hold_update_to_them(
                        ctx.table,
                        &mut update_by,
                        &select_of(&["_id", "providerType"]),
                    )
                    .await?;
                rows.iter().any(|row| {
                    call_and_sms_provider_is_at_project_host(
                        row.get("providerType").and_then(Value::as_str),
                    )
                })
            }
        };
        if at_project_host {
            assert_may_use(
                self.gate.as_ref(),
                updating_project(&update_by.props).as_deref(),
                TrialHeldBackFeature::SmsAndCallProviders,
                &update_by.props,
            )
            .await?;
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// `Monitor`, `MonitorTemplate` and `MonitorTest`: a monitor that runs the
/// project's own code, connects to a database it names, or checks a JavaScript
/// expression is held back, and so are a template and a test of one. OneUptime
/// itself makes monitors from a template, for the devices an alert policy
/// covers or a rule imports: the template waited for a card, so they do not.
/// One that it makes from anything else waits as a person's does.
#[derive(Debug, Clone)]
struct MonitorTrialHooks {
    gate: Arc<dyn TrialFeatureGate>,
}

#[async_trait]
impl ModelHooks for MonitorTrialHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if let Some(feature) = held_back_monitor_use(
            create_by.data.get("monitorType").and_then(Value::as_str),
            create_by.data.get("monitorSteps"),
        ) {
            let template = create_by.data.get("monitorTemplateId");
            let mut props = create_by.props.clone();
            props.is_root &= template.is_some_and(|template| !template.is_null());
            assert_may_use(
                self.gate.as_ref(),
                creating_project(&create_by).as_deref(),
                feature,
                &props,
            )
            .await?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if not_asked(self.gate.as_ref(), &update_by.props) {
            return Ok(OnUpdate::new(update_by));
        }
        // The type written, else each row's own.
        let written_type: Option<Option<String>> = update_by
            .data
            .get("monitorType")
            .map(|written| written.as_str().map(str::to_string));
        // Turning a monitor into one that is held back.
        let mut held_back = held_back_monitor_feature(written_type.clone().flatten().as_deref());
        // New steps for a monitor that is held back, or steps that bring a
        // JavaScript expression to any monitor.
        if held_back.is_none() {
            if let Some(steps) = update_by.data.get("monitorSteps").cloned() {
                held_back = match written_type {
                    // Every monitor the update reaches becomes one of the type written.
                    Some(written) => held_back_monitor_use(written.as_deref(), Some(&steps)),
                    // Each monitor keeps its own type.
                    None => {
                        let rows = ctx
                            .service
                            .find_rows_and_hold_update_to_them(
                                ctx.table,
                                &mut update_by,
                                &select_of(&["_id", "monitorType"]),
                            )
                            .await?;
                        let types: HashSet<Option<&str>> = rows
                            .iter()
                            .map(|row| row.get("monitorType").and_then(Value::as_str))
                            .collect();
                        types.into_iter().find_map(|monitor_type| {
                            held_back_monitor_use(monitor_type, Some(&steps))
                        })
                    }
                };
            }
        }
        if let Some(feature) = held_back {
            assert_may_use(
                self.gate.as_ref(),
                updating_project(&update_by.props).as_deref(),
                feature,
                &update_by.props,
            )
            .await?;
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// `Runbook` and `Workflow`: one with a step that runs code or calls out is
/// held back when it is saved.
#[derive(Debug, Clone)]
struct StepsTrialHooks {
    gate: Arc<dyn TrialFeatureGate>,
    feature: TrialHeldBackFeature,
    /// The column the steps are in.
    column: &'static str,
    /// Whether those steps run code or call out.
    calls_out: fn(Option<&Value>) -> bool,
}

#[async_trait]
impl ModelHooks for StepsTrialHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if (self.calls_out)(create_by.data.get(self.column)) {
            assert_may_use(
                self.gate.as_ref(),
                creating_project(&create_by).as_deref(),
                self.feature,
                &create_by.props,
            )
            .await?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if (self.calls_out)(update_by.data.get(self.column)) {
            assert_may_use(
                self.gate.as_ref(),
                updating_project(&update_by.props).as_deref(),
                self.feature,
                &update_by.props,
            )
            .await?;
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// Registers the hooks that hold a trial without a card back, asking `gate`.
/// Called where billing is on.
pub(crate) fn register_trial_feature_hooks(
    hooks: &mut PgHookRegistry,
    gate: &Arc<dyn TrialFeatureGate>,
) -> Result<(), HookRegistryError> {
    let table = |feature: TrialHeldBackFeature, on_create: bool| {
        Arc::new(HeldBackTableHooks {
            gate: Arc::clone(gate),
            feature,
            on_create,
        })
    };
    hooks.register_additional("DataSource", table(TrialHeldBackFeature::DataSources, true))?;
    hooks.register_additional("DataCheck", table(TrialHeldBackFeature::DataChecks, true))?;
    hooks.register_additional(
        "DataReconciliation",
        table(TrialHeldBackFeature::DataChecks, true),
    )?;
    hooks.register_additional("DataAsset", table(TrialHeldBackFeature::DataAssets, false))?;
    hooks.register_additional(
        "DataBiConnection",
        table(TrialHeldBackFeature::BiConnections, true),
    )?;
    hooks.register_additional(
        "DataSecuritySetting",
        table(TrialHeldBackFeature::DataSecurityScans, true),
    )?;
    hooks.register_additional(
        "LlmProvider",
        table(TrialHeldBackFeature::LlmProviders, true),
    )?;
    hooks.register_additional(
        "DataStore",
        Arc::new(DataStoreTrialHooks {
            gate: Arc::clone(gate),
        }),
    )?;
    hooks.register_additional(
        "ProjectCallSMSConfig",
        Arc::new(CallSmsProviderTrialHooks {
            gate: Arc::clone(gate),
        }),
    )?;
    for table in ["Monitor", "MonitorTemplate", "MonitorTest"] {
        let gate = Arc::clone(gate);
        hooks.register_additional(table, Arc::new(MonitorTrialHooks { gate }))?;
    }
    hooks.register_additional(
        "Runbook",
        Arc::new(StepsTrialHooks {
            gate: Arc::clone(gate),
            feature: TrialHeldBackFeature::Runbooks,
            column: "steps",
            calls_out: runbook_steps_run_code,
        }),
    )?;
    hooks.register_additional(
        "Workflow",
        Arc::new(StepsTrialHooks {
            gate: Arc::clone(gate),
            feature: TrialHeldBackFeature::Workflows,
            column: "graph",
            calls_out: workflow_graph_calls_out,
        }),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::metadata::find_table;
    use ou_db_pg::testing::{any_record, store_record};
    use ou_db_pg::{
        PgService, PgServiceConfig, SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
    };
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const PROJECT: &str = "3c4a5b6d-0000-4000-8000-000000000001";
    const PERSON: &str = "3c4a5b6d-0000-4000-8000-000000000002";

    /// OneUptime Cloud, where no project pays: it counts what it is asked.
    #[derive(Debug, Default)]
    struct NobodyPays {
        asked: AtomicUsize,
    }

    #[async_trait]
    impl TrialFeatureGate for NobodyPays {
        fn holds_back(&self) -> bool {
            true
        }

        async fn may_use(&self, _project_id: &str) -> Result<bool, DbError> {
            self.asked.fetch_add(1, Ordering::SeqCst);
            Ok(false)
        }
    }

    /// A service on a database nothing listens on: a hook that reads fails.
    fn unreachable_service() -> Result<PgService, sqlx::Error> {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(250))
            .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;
        Ok(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool, None)),
            PgServiceConfig::default(),
        ))
    }

    fn member() -> InteractionProps {
        InteractionProps::for_user(PERSON, Some(PROJECT))
    }

    fn row(value: Value) -> Map<String, Value> {
        match value {
            Value::Object(map) => map,
            _ => Map::new(),
        }
    }

    /// What the hooks registered for `table` answer a create of `data` by `props`.
    async fn create(
        gate: &Arc<dyn TrialFeatureGate>,
        table: &str,
        data: Value,
        props: InteractionProps,
    ) -> Result<Result<(), DbError>, Box<dyn std::error::Error>> {
        let mut registry = PgHookRegistry::default();
        register_trial_feature_hooks(&mut registry, gate)?;
        let service = unreachable_service()?;
        let table = find_table(table).ok_or("no such table")?;
        let hooks = registry
            .get(table.table_name)
            .ok_or_else(|| format!("{} waits for no card", table.table_name))?;
        let ctx = HookContext {
            service: &service,
            table,
        };
        Ok(hooks
            .on_before_create(ctx, CreateBy::new(row(data), props))
            .await
            .map(|_| ()))
    }

    /// What the hooks registered for `table` answer an update of one row to `data` by `props`.
    async fn update(
        gate: &Arc<dyn TrialFeatureGate>,
        table: &str,
        data: Value,
        props: InteractionProps,
    ) -> Result<Result<(), DbError>, Box<dyn std::error::Error>> {
        let mut registry = PgHookRegistry::default();
        register_trial_feature_hooks(&mut registry, gate)?;
        let service = unreachable_service()?;
        let table = find_table(table).ok_or("no such table")?;
        let hooks = registry
            .get(table.table_name)
            .ok_or_else(|| format!("{} waits for no card", table.table_name))?;
        let ctx = HookContext {
            service: &service,
            table,
        };
        let query = row(json!({ "_id": PROJECT }));
        Ok(hooks
            .on_before_update(ctx, UpdateBy::new(query, row(data), props))
            .await
            .map(|_| ()))
    }

    fn held_back(answer: &Result<(), DbError>, feature: TrialHeldBackFeature) -> bool {
        matches!(answer, Err(DbError::PaymentRequired(m)) if *m == feature.held_back_message())
    }

    #[tokio::test]
    async fn making_or_changing_a_held_back_record_tells_the_project_to_add_a_card() -> TestResult {
        let gate: Arc<dyn TrialFeatureGate> = Arc::new(NobodyPays::default());
        for (table, feature) in [
            ("DataSource", TrialHeldBackFeature::DataSources),
            ("DataCheck", TrialHeldBackFeature::DataChecks),
            ("DataReconciliation", TrialHeldBackFeature::DataChecks),
            ("DataBiConnection", TrialHeldBackFeature::BiConnections),
            (
                "DataSecuritySetting",
                TrialHeldBackFeature::DataSecurityScans,
            ),
            ("LlmProvider", TrialHeldBackFeature::LlmProviders),
        ] {
            let made = create(&gate, table, json!({ "name": "x" }), member()).await?;
            assert!(held_back(&made, feature), "{table}: {made:?}");
            let changed = update(&gate, table, json!({ "name": "y" }), member()).await?;
            assert!(held_back(&changed, feature), "{table}: {changed:?}");
        }
        // A data asset is found by OneUptime; changing one is held back.
        assert_eq!(
            create(&gate, "DataAsset", json!({}), member()).await?,
            Ok(())
        );
        let changed = update(&gate, "DataAsset", json!({ "name": "y" }), member()).await?;
        assert!(
            held_back(&changed, TrialHeldBackFeature::DataAssets),
            "{changed:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn oneuptimes_own_writes_and_a_master_admins_are_not_asked() -> TestResult {
        let nobody_pays = Arc::new(NobodyPays::default());
        let gate: Arc<dyn TrialFeatureGate> = Arc::clone(&nobody_pays) as Arc<dyn TrialFeatureGate>;
        for props in [
            InteractionProps::root(),
            InteractionProps::master_admin(Some(PERSON)),
        ] {
            assert_eq!(
                create(
                    &gate,
                    "DataSource",
                    json!({ "projectId": PROJECT }),
                    props.clone()
                )
                .await?,
                Ok(())
            );
            // Not asked, so nothing is read either: the database here cannot be.
            assert_eq!(
                update(&gate, "DataStore", json!({ "name": "y" }), props.clone()).await?,
                Ok(())
            );
        }
        assert_eq!(nobody_pays.asked.load(Ordering::SeqCst), 0);
        Ok(())
    }

    #[tokio::test]
    async fn a_self_hosted_server_holds_nothing_back() -> TestResult {
        let gate: Arc<dyn TrialFeatureGate> = Arc::new(ou_db_pg::trial_features::NothingHeldBack);
        assert_eq!(
            create(&gate, "DataSource", json!({ "name": "x" }), member()).await?,
            Ok(())
        );
        assert_eq!(
            update(&gate, "DataStore", json!({ "name": "y" }), member()).await?,
            Ok(())
        );
        Ok(())
    }

    #[tokio::test]
    async fn only_stores_outside_oneuptime_are_held_back() -> TestResult {
        let gate: Arc<dyn TrialFeatureGate> = Arc::new(NobodyPays::default());
        for kind in ["Logs", "Traces", "Metrics", "Security Events"] {
            assert_eq!(
                create(&gate, "DataStore", json!({ "kind": kind }), member()).await?,
                Ok(()),
                "{kind}"
            );
        }
        for data in [
            json!({ "kind": "PostgreSQL" }),
            json!({ "kind": "AWS S3 Bucket" }),
            json!({}),
        ] {
            let made = create(&gate, "DataStore", data.clone(), member()).await?;
            assert!(
                held_back(&made, TrialHeldBackFeature::DataStores),
                "{data}: {made:?}"
            );
        }
        // Moving a store to a kind outside OneUptime is held back before anything is read.
        let moved = update(&gate, "DataStore", json!({ "kind": "Snowflake" }), member()).await?;
        assert!(
            held_back(&moved, TrialHeldBackFeature::DataStores),
            "{moved:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn only_providers_at_a_host_the_project_names_are_held_back() -> TestResult {
        let gate: Arc<dyn TrialFeatureGate> = Arc::new(NobodyPays::default());
        assert_eq!(
            create(
                &gate,
                "ProjectCallSMSConfig",
                json!({ "providerType": "Twilio" }),
                member()
            )
            .await?,
            Ok(())
        );
        assert_eq!(
            create(
                &gate,
                "ProjectCallSMSConfig",
                json!({ "name": "x" }),
                member()
            )
            .await?,
            Ok(())
        );
        for provider in [
            "Gateway",
            "HTTP Template",
            "SMPP",
            "SNPP",
            "SIP Voice Gateway",
        ] {
            let made = create(
                &gate,
                "ProjectCallSMSConfig",
                json!({ "providerType": provider }),
                member(),
            )
            .await?;
            assert!(
                held_back(&made, TrialHeldBackFeature::SmsAndCallProviders),
                "{provider}"
            );
            let moved = update(
                &gate,
                "ProjectCallSMSConfig",
                json!({ "providerType": provider }),
                member(),
            )
            .await?;
            assert!(
                held_back(&moved, TrialHeldBackFeature::SmsAndCallProviders),
                "{provider}"
            );
        }
        // A change that leaves the provider alone is not asked, and reads nothing.
        assert_eq!(
            update(
                &gate,
                "ProjectCallSMSConfig",
                json!({ "name": "y" }),
                member()
            )
            .await?,
            Ok(())
        );
        assert_eq!(
            update(
                &gate,
                "ProjectCallSMSConfig",
                json!({ "providerType": "Twilio" }),
                member()
            )
            .await?,
            Ok(())
        );
        Ok(())
    }

    #[tokio::test]
    async fn whatever_says_what_a_monitor_checks_waits_for_a_card() -> TestResult {
        let gate: Arc<dyn TrialFeatureGate> = Arc::new(NobodyPays::default());
        // The tables whose records hold steps: monitors, what monitors are made
        // from, and tests of them. A new one, such as a rule's, is found here.
        let tables: Vec<&str> = ou_schema_ir::pg_tables()
            .iter()
            .filter(|table| {
                table.columns().iter().any(|column| {
                    column.server_owned != Some("always")
                        && (column.name == "monitorSteps"
                            || column.column_type == Some("MonitorSteps"))
                })
            })
            .map(|table| table.table_name)
            .collect();
        assert!(tables.contains(&"MonitorTemplate"), "{tables:?}");
        let javascript =
            json!({ "value": { "filters": [{ "checkOn": "JavaScript Expression" }] } });
        // What is written, and the feature a card is asked for.
        let cases = [
            (json!({ "monitorType": "Website" }), None),
            (json!({ "name": "y" }), None),
            (
                json!({ "monitorType": "Custom JavaScript Code" }),
                Some(TrialHeldBackFeature::CustomCodeMonitors),
            ),
            (
                json!({ "monitorType": "Synthetic Monitor" }),
                Some(TrialHeldBackFeature::CustomCodeMonitors),
            ),
            (
                json!({ "monitorType": "SQL Query" }),
                Some(TrialHeldBackFeature::DatabaseMonitors),
            ),
            (
                json!({ "monitorType": "API", "monitorSteps": javascript }),
                Some(TrialHeldBackFeature::JavaScriptCriteria),
            ),
        ];
        for (written, feature) in cases {
            let answer = feature.map_or(Ok(()), |feature: TrialHeldBackFeature| {
                Err(DbError::PaymentRequired(feature.held_back_message()))
            });
            for table in &tables {
                let made = create(&gate, table, written.clone(), member()).await?;
                assert_eq!(made, answer, "{table} {written}");
                // The type that is written counts, without the record being read.
                let changed = update(&gate, table, written.clone(), member()).await?;
                assert_eq!(changed, answer, "{table} {written}");
            }
        }
        Ok(())
    }

    /// What an update says of the kind of the records it writes, and what it leaves to them.
    #[tokio::test]
    async fn a_change_that_does_not_say_what_a_record_is_asks_the_record() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let gate: Arc<dyn TrialFeatureGate> = Arc::new(NobodyPays::default());
        let mut config = PgServiceConfig::default();
        register_trial_feature_hooks(&mut config.hooks, &gate)?;
        let service = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), config);
        let mut owner = member();
        let everything = UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        };
        owner
            .user_tenant_access_permission
            .insert(PROJECT.to_string(), everything);

        let renamed = json!({ "name": "Orders" });
        let configured = json!({ "providerConfig": { "host": "sms.example.com" } });
        let steps = json!({ "monitorSteps": { "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [] } } });
        let javascript = json!({ "monitorSteps": { "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [], "filters": [{ "checkOn": "JavaScript Expression" }] } } });
        let stores = Some(TrialHeldBackFeature::DataStores);
        let providers = Some(TrialHeldBackFeature::SmsAndCallProviders);
        let code = Some(TrialHeldBackFeature::CustomCodeMonitors);
        let databases = Some(TrialHeldBackFeature::DatabaseMonitors);
        let criteria = Some(TrialHeldBackFeature::JavaScriptCriteria);
        // The records an update writes, by the column that says what they are; what is written;
        // and the feature a card is asked for.
        for (table, column, kinds, written, feature) in [
            ("DataStore", "kind", &["Logs"][..], &renamed, None),
            ("DataStore", "kind", &["PostgreSQL"], &renamed, stores),
            (
                "DataStore",
                "kind",
                &["Logs", "PostgreSQL"],
                &renamed,
                stores,
            ),
            (
                "ProjectCallSMSConfig",
                "providerType",
                &["Twilio"],
                &configured,
                None,
            ),
            (
                "ProjectCallSMSConfig",
                "providerType",
                &["SMPP"],
                &renamed,
                None,
            ),
            (
                "ProjectCallSMSConfig",
                "providerType",
                &["SMPP"],
                &configured,
                providers,
            ),
            (
                "ProjectCallSMSConfig",
                "providerType",
                &["Twilio", "SMPP"],
                &configured,
                providers,
            ),
            ("Monitor", "monitorType", &["Website"], &steps, None),
            (
                "Monitor",
                "monitorType",
                &["Synthetic Monitor"],
                &renamed,
                None,
            ),
            (
                "Monitor",
                "monitorType",
                &["Synthetic Monitor"],
                &steps,
                code,
            ),
            ("Monitor", "monitorType", &["SQL Query"], &steps, databases),
            (
                "Monitor",
                "monitorType",
                &["Website", "SQL Query"],
                &steps,
                databases,
            ),
            (
                "Monitor",
                "monitorType",
                &["Website"],
                &javascript,
                criteria,
            ),
            (
                "MonitorTemplate",
                "monitorType",
                &["SQL Query"],
                &steps,
                databases,
            ),
        ] {
            let descriptor = find_table(table).ok_or("no such table")?;
            let project = Uuid::parse_str(PROJECT)?;
            let mut ids = Vec::new();
            for kind in kinds {
                let id = Uuid::new_v4();
                let mut stored = any_record(descriptor, id, project, |column| !column.nullable);
                stored.insert(column.to_string(), json!(kind));
                store_record(&pool, table, &stored).await?;
                ids.push(id);
            }
            let query = row(json!({ "_id": { "_type": "Includes", "value": ids } }));
            let changed = service
                .update_by(
                    descriptor,
                    UpdateBy::new(query, row(written.clone()), owner.clone()),
                )
                .await;
            let expected = match feature {
                Some(feature) => Err(DbError::PaymentRequired(feature.held_back_message())),
                None => Ok(u64::try_from(kinds.len())?),
            };
            assert_eq!(changed, expected, "{table} {kinds:?} {written}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_monitor_oneuptime_makes_waits_for_a_card_unless_its_template_did() -> TestResult {
        let gate: Arc<dyn TrialFeatureGate> = Arc::new(NobodyPays::default());
        let made_from = |template: Value| {
            json!({
                "projectId": PROJECT,
                "monitorType": "Custom JavaScript Code",
                "monitorTemplateId": template,
            })
        };
        let root = InteractionProps::root;
        assert_eq!(
            create(&gate, "Monitor", made_from(json!(PERSON)), root()).await?,
            Ok(())
        );
        let made = create(&gate, "Monitor", made_from(Value::Null), root()).await?;
        assert!(
            held_back(&made, TrialHeldBackFeature::CustomCodeMonitors),
            "{made:?}"
        );
        // A person's names a template too, and is asked all the same.
        let made = create(&gate, "Monitor", made_from(json!(PERSON)), member()).await?;
        assert!(
            held_back(&made, TrialHeldBackFeature::CustomCodeMonitors),
            "{made:?}"
        );
        let website = json!({ "projectId": PROJECT, "monitorType": "Website" });
        assert_eq!(create(&gate, "Monitor", website, root()).await?, Ok(()));
        Ok(())
    }

    #[tokio::test]
    async fn runbooks_and_workflows_that_run_code_or_call_out_are_held_back() -> TestResult {
        let gate: Arc<dyn TrialFeatureGate> = Arc::new(NobodyPays::default());
        let checklist = json!({ "steps": [{ "type": "Manual" }, { "type": "AI" }] });
        assert_eq!(
            create(&gate, "Runbook", checklist.clone(), member()).await?,
            Ok(())
        );
        assert_eq!(update(&gate, "Runbook", checklist, member()).await?, Ok(()));
        let script = json!({ "steps": [{ "type": "Manual" }, { "type": "Bash" }] });
        let made = create(&gate, "Runbook", script.clone(), member()).await?;
        assert!(held_back(&made, TrialHeldBackFeature::Runbooks), "{made:?}");
        let changed = update(&gate, "Runbook", script, member()).await?;
        assert!(
            held_back(&changed, TrialHeldBackFeature::Runbooks),
            "{changed:?}"
        );

        let graph = |component: &str| {
            json!({ "graph": { "nodes": [
                { "data": { "metadataId": "webhook" } },
                { "data": { "metadataId": component } }
            ] } })
        };
        assert_eq!(
            create(&gate, "Workflow", graph("log"), member()).await?,
            Ok(())
        );
        assert_eq!(
            update(&gate, "Workflow", graph("if-else"), member()).await?,
            Ok(())
        );
        let made = create(&gate, "Workflow", graph("javascript"), member()).await?;
        assert!(
            held_back(&made, TrialHeldBackFeature::Workflows),
            "{made:?}"
        );
        let changed = update(&gate, "Workflow", graph("api-post"), member()).await?;
        assert!(
            held_back(&changed, TrialHeldBackFeature::Workflows),
            "{changed:?}"
        );
        Ok(())
    }
}
