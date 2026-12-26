//! Clean Rust implementation of the OneUptime Runbook Execution Engine,
//! RunnerJob Governance, Public Webhooks, Runner/AI-Agent HTTP Ingress,
//! Production Runner Runtime, `InHouseCodeAgent`, and fail-closed `RunnerSandboxDriver`
//! (`ou-runbook`, Phase 6.4 / `#13749`).

mod agent_ai_settings;
mod agent_identity;
mod agent_posture;
pub mod ai_output;
mod cloud_account_agent;
pub mod code_agent;
pub mod code_agent_context;
pub mod code_agent_retry;
pub mod code_agent_tools;
pub mod code_fix_git;
pub mod code_fix_log;
pub mod code_fix_task;
pub mod code_host_pull_request;
pub mod code_task_outcome;
pub mod engine;
pub mod git_command_error;
pub mod git_host_guard;
pub mod governance;
mod in_cluster_runner;
#[cfg(unix)]
pub mod js_step_process;
pub mod js_step_sandbox;
pub mod kubectl_step;
mod kubernetes_action;
mod linked_records;
mod mcp_http;
mod mcp_proxy;
mod mcp_stdio;
pub mod pg_store;
mod runner_git;
pub mod runner_runtime;
pub mod server_api;
pub mod ssh_step;
mod step_dirs;
pub mod variables;
pub mod worker_executor;

// Node's kubectl policy and write scope, and the JavaScript-compatible JSON
// reader they and the MCP modules share, live in `ou-kubectl-policy`: the
// host agent enforces the same policy without building the Runner. They keep
// their paths here (`ou_runbook::kubectl_policy`, `crate::js_json`).
use ou_kubectl_policy::js_json;
pub use ou_kubectl_policy::{kubectl_policy, kubectl_write_scope};

pub use ou_jobs::{RUNBOOK_EXECUTION_JOB_NAME, RUNBOOK_QUEUE_NAME};

pub use code_agent::{
    agent_loop_result_key, build_repair_prompt, code_fix_command_environment, fingerprint_text,
    is_runner_own_env_name, is_same_server_redirect, memory_brief_section, run_build_verification,
    task_id_prefix, verification_commands, without_runner_own_environment, AgentLoopDetector,
    AgentLoopToolCall, AgentLoopVerdict, BuildVerificationReport, CodeAgentError,
    CodeAgentRunOutcome, CodeAgentServer, CodeAgentWorkspaceGuard, CodeFixBackendClient,
    CodeFixTaskContext, CodeFixTaskType, FixReproductionStatus, FixVerificationStatus,
    InHouseCodeAgent, LlmCallOptions, LlmCompletionResponse, LlmMessage, LlmToolCall,
    LlmToolDefinition, ModelCallFailure, OpenPullRequestRequest, ProductionQuestion,
    ProductionTelemetry, PullRequestMetadata, RecordPullRequestRequest, ReproductionPhaseState,
    ReproductionStateMachine, RunnerSandboxConfig, RunnerSandboxDriver, SandboxExecutionResult,
    SandboxNetworkPolicy, SandboxRuntimeMode, TaskHandlerRegistry, TaskHandlerSpec,
    TelemetryService, TelemetryToolAnswer, TelemetryToolsOffer, TestWeakeningFinding,
    TestWeakeningGuard, VerificationFailure, VerificationOutcome, WorkspaceTarget,
    WorkspaceToolRuntime, ALL_CODE_FIX_TASK_TYPES, BACKEND_AI_AGENT_ENDPOINTS,
    KEEP_RUN_ALIVE_INTERVAL, MAX_SANDBOX_COMMAND_OUTPUT_BYTES, MAX_SANDBOX_CPUS,
    MAX_SANDBOX_MEMORY_MB, MAX_SANDBOX_PIDS_LIMIT, MAX_SANDBOX_TMPFS_SIZE_MB,
    MAX_VERIFICATION_REPAIR_ATTEMPTS, MIN_SANDBOX_CPUS, MIN_SANDBOX_MEMORY_MB,
    MIN_SANDBOX_PIDS_LIMIT, MIN_SANDBOX_TMPFS_SIZE_MB, NO_COMMANDS_RUNNER_VERIFICATION_SUMMARY,
    NO_COMMANDS_VERIFICATION_SUMMARY, RUNNER_CODE_FIX_CAPABILITIES,
    RUNNER_CODE_FIX_CAPABILITIES_FIELD, RUNNER_SANDBOX_HOST_INFO_KEY,
    UNSANDBOXED_GLOBAL_RUNNER_REFUSAL, VERIFICATION_COMMAND_TIMEOUT, WORKSPACE_TOOL_NAMES,
};
pub use code_agent_tools::{
    build_system_prompt, code_agent_tool_definitions, command_max_seconds,
    describe_command_timed_out, repository_instructions, requested_command_timeout_seconds,
    run_command_tool_definition, workspace_tool_definitions, CodeAgentRunLimits, PlanStep,
    PlanStepStatus, RepositoryInstructionsFile, RunStop, RunStopReason, SystemPromptOptions,
    CODE_AGENT_BEGIN,
};
pub use code_fix_git::{
    add_paths, checkout_new_branch, clone_repository, commit_changes, git_changed_files,
    parse_code_repositories, parse_repository_token, push_branch, resolve_clean_remote_url,
    ClonedRepository, CodeFixRepositorySpec, CodeFixRepositoryToken, GitCredentialHandle,
    RunnerCodeHost, AI_COMMIT_AUTHOR_EMAIL, AI_COMMIT_AUTHOR_NAME, GITHUB_TOKEN_USERNAME,
    NO_HOOKS_OPTION, SUPPORTED_CODE_HOSTS,
};
pub use code_fix_log::{CodeFixTaskLog, CodeFixTaskLogger, TaskLogLine, TaskLogSeverity};
pub use code_fix_task::{
    execute_code_fix_task, parse_review, task_details_section, CodeFixTaskFinish, CodeFixTaskRun,
    GitHubTask, NO_REPOSITORY_MESSAGE, NO_REQUEST_MESSAGE,
};
pub use code_task_outcome::{
    last_commit_changes, CodeTaskChanges, CodeTaskFileChange, CodeTaskFileDiff, CodeTaskFileStatus,
    CodeTaskOutcomeReport,
};
pub use engine::{
    can_step_type_require_approval, clamp_claim_timeout_ms, get_approval_after_last_step_id,
    get_runbook_step_wait, has_approval_after_step, is_approval_needed_before_running,
    is_step_a_stop_for_a_person, move_approvals_before_their_steps, read_runbook_steps,
    step_requires_approval_before_running, truncate_step_output, AiStepExecutionContext,
    AuthoredStepType, DefaultWorkerStepExecutor, EngineError, HttpStepExecutionContext,
    InMemoryRunbookQueue, ManualStepAction, PgRunbookQueueDispatcher, QueuedRunbookJob,
    ResolvedJobSecrets, Runbook, RunbookAuditEntry, RunbookExecution, RunbookExecutionEngine,
    RunbookExecutionStatus, RunbookQueueDispatcher, RunbookStep, RunbookStepExecutionState,
    RunbookStepExecutionStatus, RunbookStepWait, RunbookTriggerType, RunnerConnectionStatus,
    StartRunbookRequest, SweeperSummary, WorkerStepExecutor, APPROVAL_AFTER_LAST_STEP_DESCRIPTION,
    APPROVAL_AFTER_LAST_STEP_FALLBACK_ID, APPROVAL_AFTER_LAST_STEP_ID_SUFFIX,
    APPROVAL_AFTER_LAST_STEP_TITLE, DEFAULT_CLAIM_TIMEOUT_MS, MAX_CLAIM_TIMEOUT_MS,
    MIN_CLAIM_TIMEOUT_MS, RUNNER_ALIVE_WINDOW_MS,
};
pub use governance::{
    build_runbook_input_env, evaluate_kubectl_argv, generate_webhook_secret_key, glob_match,
    is_webhook_secret_key_shape, redact_runner_own_credentials, redact_secret_values,
    redact_secrets, redact_secrets_with_env, runbook_input_variable_name, validate_runbook_inputs,
    AiCommandKillSwitch, AiCommandQuotaKind, CommandPolicy, CommandPolicyResult,
    CommandPolicyVerdict, GovernanceError, HourlyAiQuotaTracker, KubectlArgvGuard, KubectlPosture,
    RunbookInputsRefusal, RunbookStepType, RunnerJob, RunnerJobOrigin, RunnerJobResult,
    RunnerJobStatus, SecretRedactor, CLAIM_NEXT_RUNNER_JOB_SQL, JOB_LEASE_MS,
    KUBECTL_DENIED_LONG_FLAGS, MAX_AI_DRY_RUN_RESOURCE_COMMAND_PER_HOUR,
    MAX_AI_INVESTIGATION_KUBECTL_PER_HOUR, MAX_AI_INVESTIGATION_RESOURCE_COMMAND_PER_HOUR,
    MAX_AI_REMEDIATION_PER_HOUR, MAX_AI_REMEDIATION_RESOURCE_COMMAND_PER_HOUR,
    REDACTED_SECRET_TEXT, RUNBOOK_INPUTS_MAX_BYTES, RUNBOOK_INPUTS_MAX_DEPTH,
};
pub use kubectl_policy::{KubectlCommandTier, KubectlPolicyResult};
pub use kubectl_step::{
    build_in_cluster_kubeconfig, build_kubeconfig, format_in_cluster_server_url,
    format_request_timeout, kubectl_request_timeout_ms, SERVICE_ACCOUNT_DIR,
};
pub use pg_store::{
    sha256_hex, AiAgentTable, PgRunbookServerState, PgRunbookStore, PgRunbookStoreError,
    PresentedIngestKey, StepRunnerResolution,
};
pub use runner_git::WorkingCopy;
pub use runner_runtime::{
    build_metrics_router, compute_next_poll_delay_ms, is_retryable_ingest_status,
    poll_code_fix_work_once, resolve_effective_capabilities, result_submit_backoff,
    run_claimed_job_lifecycle, truncate_bytes, ClaimedRunnerJob, CodeFixPollOutcome,
    DefaultJsStepEvaluator, JobHeartbeatOutcome, JsStepEvaluator, KubernetesAgentRegistrationError,
    RegisteredKubernetesAgentIdentity, RunnerConfig, RunnerHeartbeatReply, RunnerIngestClient,
    RunnerLocalCapabilityOverrides, RunnerMetricsState, RunnerOtlpExporter, RunnerRegistrationMode,
    RunnerRuntime, RunnerRuntimeError, RunnerStanding, RunnerStepExecutor,
    CODE_FIX_FINAL_STATUS_RETRIES, DEFAULT_CODE_FIX_POLL_INTERVAL_MS,
    DEFAULT_SHUTDOWN_OVERALL_TIMEOUT_MS, KUBERNETES_AGENT_REGISTRATION_DEPRECATED_WARNING,
    KUBERNETES_AGENT_REGISTRATION_NOT_RUN_MESSAGE, MAX_BASH_OUTPUT_BYTES,
    MAX_CONSECUTIVE_HEARTBEAT_FAILURES, MAX_IDLE_POLL_INTERVAL_MS, MAX_KUBECTL_OUTPUT_BYTES,
    MAX_POLL_BACKOFF_MS, MAX_RETRY_AFTER_MS, PRE_SPAWN_HEARTBEAT_TIMEOUT_MS,
    RESULT_SUBMIT_MAX_ATTEMPTS, RUNNER_ID_NOT_SET_MESSAGE, RUNNER_KEY_NOT_SET_MESSAGE,
    SHARED_RUNNER_REMOVED_MESSAGE,
};
pub use server_api::{
    build_router, inflate_ingest_json_body, DatabaseAgentDataObservability,
    ExternalMcpServerConfig, RegisteredKubernetesAiAgent, RegisteredResourceAiAgent,
    RegisteredRunner, RegistrationSurface, RunbookServerState, RunnerCapabilitySet,
    ServerSecurityConfig, TelemetryIngestKeyRecord, DATA_OBSERVABILITY_NOT_SERVED_MESSAGE,
    KUBECTL_SCRIPT_NEEDS_NEWER_RUNNER, MAX_INGEST_DECOMPRESSED_BODY_BYTES,
    RUNBOOK_WEBHOOK_CALLS_PER_ADDRESS_PER_MINUTE, RUNBOOK_WEBHOOK_COUNTER_UNAVAILABLE_MESSAGE,
    RUNBOOK_WEBHOOK_MAX_ACTIVE_RUNS, RUNBOOK_WEBHOOK_RUNS_PER_MINUTE,
    SSH_HOST_KEY_NEEDS_NEWER_RUNNER,
};
pub use ssh_step::{
    host_key_mismatch_message, host_key_type_mismatch_message, read_pinned_ssh_host_keys,
    ssh_host_key_algorithms, ssh_host_key_fingerprint, unchecked_host_key_note, SshFailure,
    SshHostKey, SshRun, SshSignIn, SshTransport, SystemSshTransport,
};
pub use variables::{
    describe_runbook_variable_problems, fill_http_step_json_text, fill_http_step_payload,
    find_runbook_variable_references, find_runbook_variable_references_in,
    get_ca_certificate_pem_problem, get_ca_certificate_problem,
    get_http_step_ca_certificate_run_refusal, get_http_step_ca_certificate_variable,
    get_http_step_certificate_settings, get_http_step_variable_references,
    get_http_step_variable_texts, get_pinned_ssh_host_keys, get_runbook_job_secret_fields,
    get_runbook_job_variable_references, get_runbook_job_variable_texts, get_ssh_host_key_problem,
    is_ssh_private_key, is_valid_runbook_variable_name, job_uses_runbook_variables,
    parse_single_runbook_variable_reference, prepare_job_variables,
    read_runbook_variable_reference, redact_http_step_secrets, replace_runbook_variable_references,
    resolve_runbook_variables, CaCertificateProblem, HttpStepCertificateSettings,
    PreparedJobVariables, ResolvedRunbookVariable, RunbookVariableAccess, RunbookVariableProblem,
    RunbookVariableProblemReason, RunbookVariableRecord, RunbookVariableReference,
    RunbookVariableResolution, RunbookVariableScope, HTTP_STEP_CA_CERTIFICATE_MAX_LENGTH,
    HTTP_STEP_VARIABLES_OUTSIDE_RUN_MESSAGE, HTTP_STEP_VARIABLES_UNREAD_MESSAGE,
    KUBECONFIG_CREDENTIAL_TYPE, LEGACY_RUNBOOK_SECRET_PREFIX, REMOVED_CREDENTIAL_COMMAND_REFUSAL,
    REMOVED_CREDENTIAL_STEP_REFUSAL, RUNBOOK_VARIABLE_NAME_MAX_LENGTH, SSH_CREDENTIAL_TYPE,
};
pub use worker_executor::RunbookJobExecutor;
