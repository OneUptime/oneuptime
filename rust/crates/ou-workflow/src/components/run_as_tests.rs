//! A step that takes the ID of a record, or that starts something, acts as what its workflow runs
//! as. This names every such step, and runs it to see whom its backend or its store is asked as:
//! a new step fails here until it is on one of the two lists, and is handed the run's principal.

use super::*;
use crate::builder::catalog::{catalog, Component};
use crate::live_integration::LiveIntegrationBackend;
use crate::production_verify::{
    ProductionHealthQuery, ProductionHealthReader, ProductionHealthSnapshot,
};
use crate::test_step_context::StepHarness;
use crate::{
    AiGenerateTextRequest, AiGenerateTextResult, AiTextBackend, OnCallPageBackend,
    OnCallPageRequest, OnCallPageResult, OpenStackFixProposalOutcome, OpenStackFixProposalRequest,
    OpenStackFixProposer, RunbookStartBackend, RunbookStartRequest, RunbookStartResult,
};
use ou_db_pg::InteractionProps;

const PROJECT: &str = "99999999-9999-4999-8999-999999999990";
const RECORD: &str = "99999999-9999-4999-8999-999999999991";

/// The step that starts another workflow. The engine starts it, and can't without what the run
/// acts as, which is a field of what it starts workflows with (`EngineChildInvoker`);
/// `workflow_child_runs` tests which workflows a run starts.
const STARTS_A_WORKFLOW: &str = "workflow-run";

/// The steps that act on nothing of the project's: they start a run, decide where it goes on,
/// work on values, or send what they are given with the access their own settings hold.
const ACT_ON_NO_RECORD: [&str; 31] = [
    "webhook",
    "manual",
    "schedule",
    "incoming-email",
    "huntress-incident-report",
    "if-else",
    "switch",
    "for-each",
    "sleep",
    "request-approval",
    "log",
    "api-get",
    "api-get-by-id",
    "api-post",
    "api-put",
    "api-patch",
    "api-delete",
    "javascript",
    "javascript-check",
    "json-to-text",
    "text-to-json",
    "merge-json",
    "transform-data",
    "send-email",
    "slack-send-message-to-channel",
    "discord-send-message-to-channel",
    "microsoft-teams-send-message-to-channel",
    "telegram-send-message-to-chat",
    "irc-send-message-to-channel",
    "mattermost-send-message-to-channel",
    "zabbix-update-problem",
];

/// The kinds of setting that name no record. Any other kind, such as "Runbook Select", names one.
const NAMES_NO_RECORD: [&str; 18] = [
    "Any Type",
    "Choice",
    "CronTab",
    "Decimal",
    "Dictionary of String",
    "HTML",
    "JavaScript",
    "JSON",
    "Long Text",
    "Markdown",
    "Number",
    "Operator",
    "Password",
    "Switch Cases",
    "Text",
    "True or False",
    "URL",
    "Value Type",
];

/// The steps that take the ID of a record or start something, each with settings that have it ask.
fn acting_steps() -> Vec<(&'static str, Value)> {
    let page = |setting: &str| {
        let mut args = json!({ "about": "alert", "alert-id": RECORD });
        args[setting] = json!([RECORD]);
        args
    };
    let file = json!({ "recordType": "Incident", "recordId": RECORD });
    let event = json!({ "what-happened": "ack", "outside-id": "OPS-7" });
    vec![
        ("page-users", page("users")),
        ("page-team", page("teams")),
        ("page-on-call", page("on-call-schedules")),
        ("page-on-call-policy", page("on-call-policies")),
        (
            "runbook-run",
            json!({ "runbookId": RECORD, "alertId": RECORD }),
        ),
        ("ai-generate-text", json!({ "prompt": "What is wrong?" })),
        (
            "openstack-propose-fix",
            json!({ "alert-id": RECORD, "command": "openstack server reboot web-1" }),
        ),
        ("verify-production-health", json!({ "service-id": RECORD })),
        ("get-files-from-markdown", file.clone()),
        ("get-attachments-from-record", file),
        ("incident-from-another-tool", event.clone()),
        ("alert-from-another-tool", event),
    ]
}

/// Stands behind every step, and keeps whom it is asked as. It does nothing.
#[derive(Debug, Default)]
struct Asked(Mutex<Vec<InteractionProps>>);

impl Asked {
    /// Keeps whom `principal` asks as, and refuses.
    fn by<T>(&self, principal: &RunPrincipal) -> Result<T, WorkflowError> {
        self.0.lock().push(caller_of(principal)?);
        Err(only_asked())
    }
}

fn only_asked() -> WorkflowError {
    WorkflowError::StepRefused("Only asked.".to_string())
}

fn caller_of(principal: &RunPrincipal) -> Result<InteractionProps, WorkflowError> {
    let grant = principal.grant().map_err(WorkflowError::StepRefused)?;
    Ok(principal.props(&grant))
}

#[async_trait]
impl OnCallPageBackend for Asked {
    async fn page(
        &self,
        _request: OnCallPageRequest,
        principal: &RunPrincipal,
    ) -> Result<OnCallPageResult, WorkflowError> {
        self.by(principal)
    }
}

#[async_trait]
impl RunbookStartBackend for Asked {
    async fn start_runbook(
        &self,
        _request: RunbookStartRequest,
        principal: &RunPrincipal,
    ) -> Result<RunbookStartResult, WorkflowError> {
        self.by(principal)
    }
}

#[async_trait]
impl AiTextBackend for Asked {
    async fn generate(
        &self,
        _request: AiGenerateTextRequest,
        principal: &RunPrincipal,
    ) -> Result<AiGenerateTextResult, WorkflowError> {
        self.by(principal)
    }
}

#[async_trait]
impl OpenStackFixProposer for Asked {
    async fn propose(
        &self,
        _request: OpenStackFixProposalRequest,
        principal: &RunPrincipal,
    ) -> Result<OpenStackFixProposalOutcome, WorkflowError> {
        self.by(principal)
    }
}

#[async_trait]
impl ProductionHealthReader for Asked {
    async fn read_health(
        &self,
        _query: &ProductionHealthQuery,
        caller: &InteractionProps,
    ) -> Result<Option<ProductionHealthSnapshot>, WorkflowError> {
        self.0.lock().push(caller.clone());
        Err(only_asked())
    }
}

#[async_trait]
impl BaseModelStore for Asked {
    async fn is_private_record(&self, _table_name: &str, _record_id: &str) -> bool {
        false
    }

    async fn create_one(
        &self,
        _table_name: &str,
        principal: &RunPrincipal,
        _data: Map<String, Value>,
    ) -> Result<Value, WorkflowError> {
        self.by(principal)
    }

    async fn find_many(
        &self,
        _table_name: &str,
        principal: &RunPrincipal,
        _query: &Map<String, Value>,
        _select: Option<&Map<String, Value>>,
        _limit: usize,
    ) -> Result<Vec<Value>, WorkflowError> {
        self.by(principal)
    }

    async fn update_many(
        &self,
        _table_name: &str,
        principal: &RunPrincipal,
        _query: &Map<String, Value>,
        _data: &Map<String, Value>,
        _skip: usize,
        _limit: usize,
    ) -> Result<usize, WorkflowError> {
        self.by(principal)
    }

    async fn delete_many(
        &self,
        _table_name: &str,
        principal: &RunPrincipal,
        _query: &Map<String, Value>,
        _skip: usize,
        _limit: usize,
    ) -> Result<usize, WorkflowError> {
        self.by(principal)
    }

    async fn markdown_files(
        &self,
        _table: &'static PgTableDescriptor,
        principal: &RunPrincipal,
        _record_id: Uuid,
    ) -> Result<MarkdownFiles, WorkflowError> {
        self.by(principal)
    }

    async fn attachments(
        &self,
        _table: &'static PgTableDescriptor,
        principal: &RunPrincipal,
        _record_id: Uuid,
    ) -> Result<RecordAttachments, WorkflowError> {
        self.by(principal)
    }
}

/// Whether the Builder has a setting of `step` hold the ID of a record.
fn takes_a_record(step: &Component) -> bool {
    step.arguments.iter().any(|setting| {
        setting.linked_table.is_some() || !NAMES_NO_RECORD.contains(&setting.input_type.as_str())
    })
}

#[test]
fn every_step_is_known_to_act_as_its_run_or_on_no_record() {
    let mut known: Vec<String> = acting_steps()
        .into_iter()
        .map(|(id, _)| id.to_string())
        .collect();
    known.push(STARTS_A_WORKFLOW.to_string());
    let steps = catalog().components().iter();
    let named: Vec<&str> = steps
        .filter(|step| step.table_name.is_none() && !step.is_trigger() && takes_a_record(step))
        .map(|step| step.id.as_str())
        .collect();
    assert!(named.len() > 10, "the Builder's catalog: {named:?}");
    for step in named {
        assert!(
            known.iter().any(|id| id == step),
            "{step} takes the ID of a record: put it in acting_steps()"
        );
    }

    known.extend(ACT_ON_NO_RECORD.map(String::from));
    known.sort();
    let mut built_in: Vec<String> = static_builtin_descriptors()
        .into_iter()
        .map(|step| step.id)
        .collect();
    built_in.sort();
    assert_eq!(known, built_in, "each step is on one of the two lists");
}

#[tokio::test]
async fn a_step_that_acts_is_handed_what_the_workflow_runs_as() -> Result<(), WorkflowError> {
    let registry = ComponentRegistry::new();
    for (step, args) in acting_steps() {
        let asked = Arc::new(Asked::default());
        let backend = LiveIntegrationBackend::new()
            .with_on_call_page_backend(Arc::clone(&asked) as Arc<dyn OnCallPageBackend>)
            .with_runbook_backend(Arc::clone(&asked) as Arc<dyn RunbookStartBackend>)
            .with_ai_backend(Arc::clone(&asked) as Arc<dyn AiTextBackend>)
            .with_openstack_fix_proposer(Arc::clone(&asked) as Arc<dyn OpenStackFixProposer>)
            .with_production_health_reader(Arc::clone(&asked) as Arc<dyn ProductionHealthReader>);
        let mut harness = StepHarness::as_role("Reporter");
        harness.backend = Arc::new(backend);
        harness.principal.project_id = PROJECT.to_string();
        let the_run = caller_of(&harness.principal)?;
        let mut ctx = harness.context();
        ctx.project_id = PROJECT;
        ctx.model_store = Arc::clone(&asked) as Arc<dyn BaseModelStore>;
        let args = JsValue::from(args);
        let args = args.as_object().cloned().unwrap_or_default();
        let ended = registry.execute(step, &args, &mut ctx).await;

        let callers = std::mem::take(&mut *asked.0.lock());
        assert!(!callers.is_empty(), "{step} asked nobody: {ended:?}");
        for caller in callers {
            assert_eq!(caller, the_run, "{step}");
        }
    }
    Ok(())
}
