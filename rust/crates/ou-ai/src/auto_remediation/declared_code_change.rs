//! The lasting change a fix's step stands for where its code declares what it changed, and what a
//! Code task is asked to make it last with (Node's `Utils/AiRemediation/DeclaredCodeChange.ts`,
//! #14900): a kubectl change where a GitOps controller declares the workload, or a change of a
//! value of a cloud resource declared as code (Terraform, CloudFormation, Bicep, Pulumi).
//!
//! A kubectl change to what Argo CD, Flux or a Helm release declares does not last: the
//! controller puts it back to what git declares. The same change made in git does. What a task
//! is asked holds only technical facts of the Kubernetes object and of who declares it - never an
//! incident's or alert's own words - and a task asked for a private record is told to keep its
//! pull request to the configuration change.
//!
//! A cloud resource declared as code takes its values from that code: a change made to it live is
//! put back by the next apply. Only a change that sets a value the code declares - a scale, a
//! concurrency, a roll back to a version - has a lasting change (`getLastingCloudChange`), and
//! its request names where each kind of code keeps that value (`getDeclaredCodeChangeRequest`).

use ou_code_host::declared_code::{DeclaredCode, DeclaredCodeKind};
use ou_kubectl_policy::{evaluate_command, named_object};
use ou_model_hooks::js;
use ou_resource_policy::cloud_catalog::CloudProvider;
use serde::Serialize;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::cloud_change_words::{describe_cloud_change, parse_cloud_change};
use super::git_ops::{CommandGitOps, GitOpsController, LastingFixReason, RevertWatch};

/// The most watched fields a request names (`MAX_GITOPS_REQUEST_FIELDS`).
const MAX_REQUEST_FIELDS: usize = 10;
/// The most likely files a request names (`MAX_GITOPS_REQUEST_PATHS`).
const MAX_REQUEST_PATHS: usize = 5;
/// The largest whole number JavaScript holds exactly (`Number.MAX_SAFE_INTEGER`).
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// What a GitOps request says of who declares the workload when nobody knows who does.
const UNKNOWN_OWNER: &str = "a GitOps controller";
/// Where the lasting change goes when nobody knows who declares the workload.
const UNKNOWN_LASTING_FIX: &str = "the lasting fix is the same change in git (the Kubernetes manifest, Helm values, or Kustomize overlay that declares it)";

/// `text`, held to `length` UTF-16 units: when it is longer, its start and an ellipsis, that
/// long (`capped`). A character is never split.
pub fn capped(text: &str, length: usize) -> String {
    if js::length(text) <= length {
        return text.to_string();
    }
    format!("{}…", js::slice(text, length.saturating_sub(1)))
}

/// Whether `value` is a whole number from 1 that JavaScript holds exactly
/// (`Number.isSafeInteger(value) && value >= 1`).
pub fn is_step_number(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0 && (1.0..=MAX_SAFE_INTEGER).contains(&value)
}

/// Where the change goes in the code, as the dialog says it (`DeclaredCodeTarget`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeclaredCodeTarget {
    /// What declares it: for a workload, its `kind/name`.
    pub resource_type: String,
    /// The field that holds the value: `spec.replicas`.
    pub attribute: String,
}

/// The workload a kubectl fix changed and the change, as a pull request makes it last
/// (`LastingGitOpsChange`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastingGitOpsChange {
    /// The object's kind.
    pub object_kind: String,
    /// Its name.
    pub object_name: String,
    /// Its namespace; empty when nothing names one.
    pub object_namespace: String,
    /// The kubectl command the fix runs.
    pub command: String,
    /// What declares the object, when the fix read who does.
    pub controller: Option<GitOpsController>,
    /// The kind of the object that declares it.
    pub owner_kind: Option<String>,
    /// Its name.
    pub owner_name: Option<String>,
    /// Its namespace.
    pub owner_namespace: Option<String>,
    /// The change in a sentence, in English: "Scale deployment/web in namespace shop to 4
    /// replicas".
    pub sentence: String,
    /// Where it goes, when that is known.
    pub target: Option<DeclaredCodeTarget>,
}

/// Whether a step may have a lasting pull request (`isLastingGitOpsKubectlCommand`): a kubectl
/// step whose GitOps owner puts the change back, or that verification found put back.
pub fn is_lasting_git_ops_kubectl_command(
    is_kubectl: bool,
    git_ops: Option<&CommandGitOps>,
    revert_watch: Option<&RevertWatch>,
) -> bool {
    is_kubectl
        && (git_ops.is_some_and(|owner| owner.puts_back)
            || revert_watch.is_some_and(|watch| watch.put_back_at.is_some()))
}

/// The field a kubectl command changes, as the code declares it (`inferKubectlFieldAttribute`):
/// the first verification found put back, else the first it watched, else what the command's
/// verb sets.
fn field_attribute(command: &str, revert_watch: Option<&RevertWatch>) -> Option<String> {
    let watched = revert_watch.and_then(|watch| {
        watch
            .put_back_fields
            .first()
            .filter(|path| !path.is_empty())
            .or_else(|| {
                watch
                    .fields
                    .first()
                    .map(|field| &field.path)
                    .filter(|path| !path.is_empty())
            })
    });
    if let Some(watched) = watched {
        return Some(watched.clone());
    }
    let named = named_object(&evaluate_command(command).args)?;
    let attribute = match (named.verb.as_str(), named.subcommand.as_str()) {
        ("scale", _) => "spec.replicas",
        ("set", "image") => "spec.template.spec.containers[].image",
        ("set", "resources") => "spec.template.spec.containers[].resources",
        ("set", "env") => "spec.template.spec.containers[].env",
        ("rollout", "undo") => "spec.template",
        _ => return None,
    };
    Some(attribute.to_string())
}

/// The first of `values` that says something, or nothing.
fn first_said(values: [Option<&str>; 3]) -> String {
    values
        .into_iter()
        .flatten()
        .find(|value| !value.is_empty())
        .unwrap_or_default()
        .to_string()
}

/// The workload and the lasting change of a kubectl step whose GitOps owner, or verification,
/// says it does not last (`getLastingGitOpsChange`): the object as its owner's facts name it,
/// else as verification read it, else as the command names it. None when no object can be told.
pub fn lasting_git_ops_change(
    command: &str,
    git_ops: Option<&CommandGitOps>,
    revert_watch: Option<&RevertWatch>,
) -> Option<LastingGitOpsChange> {
    let evaluated = evaluate_command(command);
    let named = named_object(&evaluated.args);
    let object_kind = first_said([
        git_ops.map(|owner| owner.object_kind.as_str()),
        revert_watch.map(|watch| watch.kind.as_str()),
        named.as_ref().map(|named| named.kind.as_str()),
    ]);
    let object_name = first_said([
        git_ops.map(|owner| owner.object_name.as_str()),
        revert_watch.map(|watch| watch.name.as_str()),
        named.as_ref().map(|named| named.name.as_str()),
    ]);
    let object_namespace = first_said([
        git_ops.map(|owner| owner.object_namespace.as_str()),
        revert_watch.map(|watch| watch.namespace.as_str()),
        evaluated.namespace.as_deref(),
    ]);
    if object_kind.is_empty() || object_name.is_empty() {
        return None;
    }
    let object = format!("{object_kind}/{object_name}");
    let in_namespace = if object_namespace.is_empty() {
        String::new()
    } else {
        format!(" in namespace {object_namespace}")
    };
    let first_field = revert_watch
        .and_then(|watch| watch.fields.first())
        .filter(|field| !field.path.is_empty());
    let verb = named
        .as_ref()
        .map(|named| (named.verb.as_str(), named.subcommand.as_str()));
    let sentence = match (first_field, verb) {
        (Some(field), _) if field.after.is_some() => format!(
            "Set {} to {} on {object}{in_namespace}",
            field.path,
            capped(field.after.as_deref().unwrap_or_default(), 80)
        ),
        (_, Some(("scale", _))) => {
            // `--replicas=4`, read as `split("=")[1]`: nothing after the sign scales to nothing.
            let replicas = evaluated
                .args
                .iter()
                .find(|arg| arg.starts_with("--replicas="))
                .and_then(|arg| arg.split('=').nth(1))
                .filter(|replicas| !replicas.is_empty());
            match replicas {
                Some(replicas) => format!("Scale {object}{in_namespace} to {replicas} replicas"),
                None => format!("Scale {object}{in_namespace}"),
            }
        }
        (_, Some(("rollout", "undo"))) => {
            format!("Roll back {object}{in_namespace} to the previous revision")
        }
        (_, Some(("set", "image"))) => format!("Update container image on {object}{in_namespace}"),
        (_, Some(("set", "resources"))) => {
            format!("Update container resources on {object}{in_namespace}")
        }
        (_, Some(("set", "env"))) => {
            format!("Update container environment on {object}{in_namespace}")
        }
        _ => format!("Apply the kubectl change to {object}{in_namespace}"),
    };
    let target = field_attribute(command, revert_watch).map(|attribute| DeclaredCodeTarget {
        resource_type: object.clone(),
        attribute,
    });
    Some(LastingGitOpsChange {
        object_kind,
        object_name,
        object_namespace,
        command: command.to_string(),
        controller: git_ops.map(|owner| owner.controller),
        owner_kind: git_ops.map(|owner| owner.owner_kind.clone()),
        owner_name: git_ops.map(|owner| owner.owner_name.clone()),
        owner_namespace: git_ops.and_then(|owner| owner.owner_namespace.clone()),
        sentence,
        target,
    })
}

/// Why a lasting pull request is asked for (`AiRemediationGitOpsLastingFixTriggerReason`, or a
/// person's ask).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestReason {
    /// OneUptime asked: the owner reconciles the change, or verification found it put back.
    Triggered(LastingFixReason),
    /// A person asked, on the fix's card (`"manual"`).
    Manual,
}

/// What a Code task is asked to make a GitOps fix last with (`getGitOpsDeclaredCodeChangeRequest`):
/// the change, in the GitOps configuration that declares the workload, from technical facts
/// alone. A task for a private record is told to keep its pull request to the change.
pub fn git_ops_declared_code_change_request(
    change: &LastingGitOpsChange,
    git_ops: Option<&CommandGitOps>,
    revert_watch: Option<&RevertWatch>,
    reason: RequestReason,
    has_live_change_run: bool,
    matched_paths: &[String],
    is_private_record: bool,
) -> String {
    let owner = git_ops.map_or_else(|| UNKNOWN_OWNER.to_string(), CommandGitOps::describe);
    let lasting_fix = git_ops.map_or(UNKNOWN_LASTING_FIX, CommandGitOps::lasting_fix);
    let object = format!("{}/{}", change.object_kind, change.object_name);
    let command = capped(&change.command, 400);
    let mut lines = vec![
        format!(
            "{}, in the GitOps configuration ({owner}) that declares it, and open a pull request with that change.",
            change.sentence
        ),
        String::new(),
    ];
    if reason == RequestReason::Triggered(LastingFixReason::ControllerPutBack) {
        lines.push(format!(
            "OneUptime AI ran `{command}` on the live cluster, and verification observed that {owner} put the changed field(s) back to what git declares. Because live kubectl changes do not last under controller reconciliation, {lasting_fix}."
        ));
    } else {
        let ran = if has_live_change_run {
            "ran"
        } else {
            "proposed"
        };
        lines.push(format!(
            "OneUptime AI {ran} `{command}` on the live cluster, but {owner} declares {object} and reconciles declared fields back to git. Treat any live change as temporary — {lasting_fix}."
        ));
    }
    lines.push(String::new());
    lines.push("Kubernetes workload:".to_string());
    lines.push(format!("- object: {object}"));
    if !change.object_namespace.is_empty() {
        lines.push(format!("- namespace: {}", change.object_namespace));
    }
    if let Some(git_ops) = git_ops {
        lines.push(format!("- GitOps controller: {owner}"));
        if !git_ops.evidence.is_empty() {
            lines.push(format!(
                "- ownership marker: {}",
                capped(&git_ops.evidence, 200)
            ));
        }
    }
    let fields = revert_watch.map_or(&[][..], |watch| watch.fields.as_slice());
    if !fields.is_empty() {
        lines.push(String::new());
        lines.push("Observed field change(s) from the kubectl fix:".to_string());
        for field in fields.iter().take(MAX_REQUEST_FIELDS) {
            let was_put_back =
                revert_watch.is_some_and(|watch| watch.put_back_fields.contains(&field.path));
            lines.push(format!(
                "- `{}`: {} -> {}{}",
                capped(&field.path, 200),
                capped(field.before.as_deref().unwrap_or("(not set)"), 160),
                capped(field.after.as_deref().unwrap_or("(removed)"), 160),
                if was_put_back {
                    " (reverted by controller)"
                } else {
                    ""
                }
            ));
        }
    } else if revert_watch.is_some_and(|watch| watch.deleted) {
        lines.push(String::new());
        lines.push(format!(
            "Observed drift: {object} was deleted by the kubectl fix and recreated by the controller."
        ));
    }
    let paths: Vec<&String> = matched_paths
        .iter()
        .filter(|path| !js::trim(path).is_empty())
        .take(MAX_REQUEST_PATHS)
        .collect();
    if !paths.is_empty() {
        lines.push(String::new());
        lines.push("Likely files in this repository:".to_string());
        for path in paths {
            lines.push(format!("- `{}`", capped(path, 240)));
        }
    }
    lines.extend([
        String::new(),
        "Instructions:".to_string(),
        "- Locate the Kubernetes manifest, Helm chart values file (`values*.yaml`), Flux `HelmRelease`/`Kustomization`, Argo CD `Application`, or Kustomize overlay declaring this workload and environment.".to_string(),
        "- Apply only the declared-field change corresponding to the kubectl command above, scoped to this workload and environment. Do not modify unrelated services or environments.".to_string(),
        "- If the field is intentionally managed by an autoscaler (HPA/VPA) or ignored by the GitOps controller rather than declared in git, change nothing and explain why.".to_string(),
    ]);
    if is_private_record {
        lines.push("- Keep the pull request title and description strictly focused on the technical Kubernetes/GitOps configuration change; do not include private incident or alert details.".to_string());
    }
    lines.join("\n")
}

/// What a Code task asked for a step of a fix keeps of it (`AIRun.taskContext.declaredCodeChange`,
/// `DeclaredCodeChangeTaskContext`): the fix, the step and the change, as they were when it was
/// asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredCodeChangeTaskContext {
    /// The fix.
    pub suggestion_id: Uuid,
    /// The step, from 1.
    pub sequence: i64,
    /// What the step changes: `KubernetesCluster` for a kubectl step.
    pub resource_type: String,
    /// Which one: the cluster's id, or nothing.
    pub resource_id: String,
    /// The step's command.
    pub command: String,
    /// Who declares what it changes, as the dialog named them.
    pub managed_as_code: String,
}

impl DeclaredCodeChangeTaskContext {
    /// As the task's context keeps it.
    pub fn to_json(&self) -> Value {
        json!({
            "suggestionId": self.suggestion_id.to_string(),
            "sequence": self.sequence,
            "resourceType": self.resource_type,
            "resourceId": self.resource_id,
            "command": self.command,
            "managedAsCode": self.managed_as_code,
        })
    }
}

/// The task context `value` holds, or none (`readDeclaredCodeChangeTaskContext`): a fix's id, a
/// step of it from 1, and whatever text it keeps of the change.
pub fn read_declared_code_change_task_context(
    value: Option<&Value>,
) -> Option<DeclaredCodeChangeTaskContext> {
    let object: &Map<String, Value> = value?.as_object()?;
    let suggestion_id = object
        .get("suggestionId")?
        .as_str()
        .filter(|id| id.len() == 36)
        .and_then(|id| Uuid::parse_str(id).ok())?;
    let sequence = object
        .get("sequence")?
        .as_f64()
        .filter(|sequence| is_step_number(*sequence))?;
    let text = |key: &str| {
        object
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    Some(DeclaredCodeChangeTaskContext {
        suggestion_id,
        // A whole number JavaScript holds exactly, so an i64 holds it too.
        sequence: sequence as i64,
        resource_type: text("resourceType"),
        resource_id: text("resourceId"),
        command: text("command"),
        managed_as_code: text("managedAsCode"),
    })
}

// ---- A cloud resource declared as code ---------------------------------------------------

/// A change of a cloud resource that sets a value its code declares (`LastingCloudChange`): what
/// the request is written from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastingCloudChange {
    /// The cloud.
    pub provider: CloudProvider,
    /// The catalog's operation: "scale-out".
    pub operation: String,
    /// The catalog's kind: "ecs-service".
    pub kind: String,
    /// The resource's id, as the command names it.
    pub resource_id: String,
    /// Its short name.
    pub resource_name: String,
    /// What the change sets: "4", "v41".
    pub value: String,
    /// The change in plain words: "Scale the ECS service web out to 4 tasks".
    pub sentence: String,
    /// The kind of resource, in words: "ECS service".
    pub kind_name: String,
}

/// `getLastingCloudChange`: the change `command` makes on a cloud resource of type
/// `resource_type`, when it sets a value the code declares - its undo writes a value back - and
/// names that value; none for any other command (a read, a restart, a reboot, a start or a stop,
/// a fail over, a dry run).
pub fn lasting_cloud_change(resource_type: &str, command: &str) -> Option<LastingCloudChange> {
    let parsed = parse_cloud_change(resource_type, command)?;
    if parsed.dry_run_of.is_some() {
        return None;
    }
    let resource = parsed.resource.as_ref()?;
    let value_flag = parsed.operation.undo.and_then(|undo| undo.value_flag)?;
    let value = parsed
        .flags
        .get(value_flag)
        .map(ToString::to_string)
        .filter(|value| !value.is_empty())?;
    let words = describe_cloud_change(resource_type, command);
    Some(LastingCloudChange {
        provider: parsed.provider,
        operation: parsed.operation.name.to_string(),
        kind: parsed.kind_spec.kind.to_string(),
        resource_id: resource.id.clone(),
        resource_name: words
            .as_ref()
            .map_or_else(|| resource.id.clone(), |words| words.resource_name.clone()),
        value,
        sentence: words
            .as_ref()
            .map_or_else(|| command.to_string(), |words| words.sentence.clone()),
        kind_name: words.map_or_else(
            || parsed.kind_spec.kind.to_string(),
            |words| words.kind_name,
        ),
    })
}

/// Where each kind of code keeps the value of a scale, a concurrency or a roll back
/// (`SCALE_TARGETS`, `CONCURRENCY_TARGETS`, `VERSION_TARGETS`): the declaring type, and its
/// attribute.
fn code_target_of(
    operation: &str,
    provider: CloudProvider,
    kind: &str,
    code_kind: DeclaredCodeKind,
) -> Option<(&'static str, &'static str)> {
    use CloudProvider::{Aws, Azure, Gcp};
    use DeclaredCodeKind::{Bicep, CloudFormation, Pulumi, Terraform};
    let target = match (operation, provider, kind, code_kind) {
        // The count a service, group, plan or set is declared with.
        ("scale-out" | "scale-in", Aws, "ecs-service", Terraform) => {
            ("aws_ecs_service", "desired_count")
        }
        ("scale-out" | "scale-in", Aws, "ecs-service", CloudFormation) => {
            ("AWS::ECS::Service", "DesiredCount")
        }
        ("scale-out" | "scale-in", Aws, "ecs-service", Pulumi) => {
            ("aws.ecs.Service", "desiredCount")
        }
        ("scale-out" | "scale-in", Aws, "autoscaling-group", Terraform) => {
            ("aws_autoscaling_group", "desired_capacity")
        }
        ("scale-out" | "scale-in", Aws, "autoscaling-group", CloudFormation) => {
            ("AWS::AutoScaling::AutoScalingGroup", "DesiredCapacity")
        }
        ("scale-out" | "scale-in", Aws, "autoscaling-group", Pulumi) => {
            ("aws.autoscaling.Group", "desiredCapacity")
        }
        ("scale-out" | "scale-in", Azure, "app-service-plan", Terraform) => {
            ("azurerm_service_plan", "worker_count")
        }
        ("scale-out" | "scale-in", Azure, "app-service-plan", Bicep) => {
            ("Microsoft.Web/serverfarms", "sku.capacity")
        }
        ("scale-out" | "scale-in", Azure, "app-service-plan", Pulumi) => {
            ("azure-native.web.AppServicePlan", "sku.capacity")
        }
        ("scale-out" | "scale-in", Azure, "vm-scale-set", Terraform) => (
            "azurerm_linux_virtual_machine_scale_set (or azurerm_windows_virtual_machine_scale_set)",
            "instances",
        ),
        ("scale-out" | "scale-in", Azure, "vm-scale-set", Bicep) => {
            ("Microsoft.Compute/virtualMachineScaleSets", "sku.capacity")
        }
        ("scale-out" | "scale-in", Azure, "vm-scale-set", Pulumi) => {
            ("azure-native.compute.VirtualMachineScaleSet", "sku.capacity")
        }
        ("scale-out" | "scale-in", Gcp, "cloud-run-service", Terraform) => (
            "google_cloud_run_v2_service",
            "template.scaling.min_instance_count",
        ),
        ("scale-out" | "scale-in", Gcp, "cloud-run-service", Pulumi) => {
            ("gcp.cloudrunv2.Service", "template.scaling.minInstanceCount")
        }
        ("scale-out" | "scale-in", Gcp, "managed-instance-group", Terraform) => (
            "google_compute_instance_group_manager (or google_compute_region_instance_group_manager)",
            "target_size",
        ),
        ("scale-out" | "scale-in", Gcp, "managed-instance-group", Pulumi) => {
            ("gcp.compute.InstanceGroupManager", "targetSize")
        }
        ("scale-out" | "scale-in", Gcp, "app-engine-service", Terraform) => (
            "google_app_engine_standard_app_version",
            "manual_scaling.instances",
        ),
        ("scale-out" | "scale-in", Gcp, "app-engine-service", Pulumi) => {
            ("gcp.appengine.StandardAppVersion", "manualScaling.instances")
        }
        // What a function or service is declared to take at once.
        ("set-concurrency", Aws, "lambda-function", Terraform) => {
            ("aws_lambda_function", "reserved_concurrent_executions")
        }
        ("set-concurrency", Aws, "lambda-function", CloudFormation) => {
            ("AWS::Lambda::Function", "ReservedConcurrentExecutions")
        }
        ("set-concurrency", Aws, "lambda-function", Pulumi) => {
            ("aws.lambda.Function", "reservedConcurrentExecutions")
        }
        ("set-concurrency", Gcp, "cloud-run-service", Terraform) => (
            "google_cloud_run_v2_service",
            "template.max_instance_request_concurrency",
        ),
        ("set-concurrency", Gcp, "cloud-run-service", Pulumi) => {
            ("gcp.cloudrunv2.Service", "template.maxInstanceRequestConcurrency")
        }
        // The version, image or revision a service is declared to run.
        ("roll-back-service", Aws, "ecs-service", Terraform) => (
            "aws_ecs_service (and its aws_ecs_task_definition)",
            "task_definition",
        ),
        ("roll-back-service", Aws, "ecs-service", CloudFormation) => {
            ("AWS::ECS::Service", "TaskDefinition")
        }
        ("roll-back-service", Aws, "ecs-service", Pulumi) => {
            ("aws.ecs.Service", "taskDefinition")
        }
        ("roll-back-service", Aws, "lambda-alias", Terraform) => {
            ("aws_lambda_alias", "function_version")
        }
        ("roll-back-service", Aws, "lambda-alias", CloudFormation) => {
            ("AWS::Lambda::Alias", "FunctionVersion")
        }
        ("roll-back-service", Aws, "lambda-alias", Pulumi) => {
            ("aws.lambda.Alias", "functionVersion")
        }
        ("roll-back-service", Azure, "app-service", Terraform) => (
            "azurerm_linux_web_app (or azurerm_windows_web_app)",
            "site_config.application_stack",
        ),
        ("roll-back-service", Azure, "app-service", Bicep) => {
            ("Microsoft.Web/sites", "siteConfig.linuxFxVersion")
        }
        ("roll-back-service", Azure, "container-app", Terraform) => {
            ("azurerm_container_app", "template.container.image")
        }
        ("roll-back-service", Azure, "container-app", Bicep) => {
            ("Microsoft.App/containerApps", "template.containers.image")
        }
        ("roll-back-service", Gcp, "cloud-run-service", Terraform) => {
            ("google_cloud_run_v2_service", "template.containers.image")
        }
        ("roll-back-service", Gcp, "cloud-run-service", Pulumi) => {
            ("gcp.cloudrunv2.Service", "template.containers.image")
        }
        ("roll-back-service", Gcp, "app-engine-service", Terraform) => (
            "google_app_engine_standard_app_version (and google_app_engine_service_split_traffic)",
            "version_id",
        ),
        _ => return None,
    };
    Some(target)
}

/// `getDeclaredCodeTarget`: where code of `code_kind` keeps the value `change` sets, or none
/// when this guide does not know it (the code task then looks for the value itself).
pub fn declared_code_target(
    change: &LastingCloudChange,
    code_kind: DeclaredCodeKind,
) -> Option<DeclaredCodeTarget> {
    code_target_of(&change.operation, change.provider, &change.kind, code_kind).map(
        |(resource_type, attribute)| DeclaredCodeTarget {
            resource_type: resource_type.to_string(),
            attribute: attribute.to_string(),
        },
    )
}

/// The name of a kind of code (`DECLARED_CODE_KIND_NAMES`).
pub fn declared_code_kind_name(kind: DeclaredCodeKind) -> &'static str {
    match kind {
        DeclaredCodeKind::Terraform => "Terraform",
        DeclaredCodeKind::CloudFormation => "CloudFormation",
        DeclaredCodeKind::Bicep => "Bicep",
        DeclaredCodeKind::Pulumi => "Pulumi",
        DeclaredCodeKind::Crossplane => "Crossplane",
        DeclaredCodeKind::GitOps => "GitOps",
    }
}

/// What a change's request says of the resource (`DeclaredResourceFacts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredResourceFacts {
    /// Its id at the cloud.
    pub provider_resource_id: String,
    /// Its name.
    pub name: String,
    /// Its tags (labels on Google Cloud), as the inventory read them, in their order.
    pub tags: Vec<(String, String)>,
}

/// The most tags a request names (`MAX_REQUEST_TAGS`).
const MAX_REQUEST_TAGS: usize = 30;
/// The most of a tag's key, or value, a request names (`MAX_TAG_TEXT_LENGTH`).
const MAX_TAG_TEXT_LENGTH: usize = 200;

/// `getDeclaredCodeChangeRequest`: what a Code task is asked to make a cloud change last with -
/// the resource, the change and the value it sets, where this kind of code keeps that value, and
/// what to do when the value is not the code's. `replaced_value` is the value the live change
/// replaced, when it ran and said.
pub fn declared_code_change_request(
    change: &LastingCloudChange,
    declared: &DeclaredCode,
    resource: &DeclaredResourceFacts,
    command: &str,
    replaced_value: Option<&str>,
    has_live_change_run: bool,
) -> String {
    let target = declared_code_target(change, declared.kind);
    let tags: Vec<String> = resource
        .tags
        .iter()
        .take(MAX_REQUEST_TAGS)
        .map(|(key, value)| {
            format!(
                "{}={}",
                capped(key, MAX_TAG_TEXT_LENGTH),
                capped(value, MAX_TAG_TEXT_LENGTH)
            )
        })
        .collect();
    // What "in the ... code" names: the stack, or the tool ("the AWS CDK" without its "the").
    let owner = match &declared.stack_name {
        Some(stack) => format!("CloudFormation stack \"{stack}\""),
        None => declared
            .name
            .strip_prefix("the ")
            .unwrap_or(&declared.name)
            .to_string(),
    };
    let replacing = replaced_value
        .filter(|value| !value.is_empty())
        .map(|value| format!(", replacing {}", capped(value, MAX_TAG_TEXT_LENGTH)))
        .unwrap_or_default();
    let mut lines = vec![
        format!(
            "{}, in the {owner} code that declares it, and open a pull request with that change.",
            change.sentence
        ),
        String::new(),
        format!(
            "OneUptime AI {} this change on the live resource as `{command}`{replacing}. The resource is declared as code, so the next apply puts back whatever the code says: the code must say the same.",
            if has_live_change_run { "made" } else { "proposed" }
        ),
        String::new(),
        "The resource:".to_string(),
        format!("- id: {}", resource.provider_resource_id),
        format!(
            "- name: {}",
            if resource.name.is_empty() {
                &change.resource_name
            } else {
                &resource.name
            }
        ),
    ];
    if let Some(stack) = &declared.stack_name {
        lines.push(format!("- CloudFormation stack: {stack}"));
    }
    if !tags.is_empty() {
        lines.push(format!("- tags: {}", tags.join(", ")));
    }
    lines.push(String::new());
    match target {
        Some(target) => lines.push(format!(
            "In {}, the value is most likely the `{}` of the `{}` that declares this resource: set it to {}.",
            if declared.kind == DeclaredCodeKind::Terraform {
                "Terraform or OpenTofu"
            } else {
                declared_code_kind_name(declared.kind)
            },
            target.attribute,
            target.resource_type,
            change.value
        )),
        None => lines.push(format!(
            "Find the value this change sets in the {} code, and set it to {}.",
            declared_code_kind_name(declared.kind),
            change.value
        )),
    }
    lines.push("Find the resource by its name, id or tags. Change that one value and nothing else. If the code takes the value from a variable, change the value for this resource's environment only. If the value is not the code's to set - it comes from autoscaling, the code ignores changes to it, or another resource sets it - change nothing, and say where it comes from instead.".to_string());
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::super::git_ops::WatchedField;
    use super::*;

    const COMMAND: &str = "kubectl scale deployment/checkout --replicas=4 -n shop";

    fn argo() -> CommandGitOps {
        CommandGitOps {
            controller: GitOpsController::ArgoCd,
            owner_kind: "Application".to_string(),
            owner_name: "shop".to_string(),
            owner_namespace: Some("argocd".to_string()),
            evidence: "annotation argocd.argoproj.io/tracking-id".to_string(),
            repository_hint: Some("acme/shop-deploy".to_string()),
            object_kind: "deployment".to_string(),
            object_name: "checkout".to_string(),
            object_namespace: "shop".to_string(),
            puts_back: true,
            reconciles_on_its_own: true,
            summary: "Argo CD puts this back.".to_string(),
        }
    }

    fn watch(fields: Vec<WatchedField>) -> RevertWatch {
        RevertWatch {
            kind: "deployment".to_string(),
            name: "checkout".to_string(),
            namespace: "shop".to_string(),
            deleted: false,
            fields,
            more_fields: false,
            captured_at: "2026-12-17T08:00:10.000Z".to_string(),
            last_checked_at: None,
            put_back_at: None,
            put_back_fields: Vec::new(),
        }
    }

    fn field(path: &str, before: Option<&str>, after: Option<&str>) -> WatchedField {
        WatchedField {
            path: path.to_string(),
            before: before.map(str::to_string),
            after: after.map(str::to_string),
        }
    }

    fn change_of(command: &str) -> Option<LastingGitOpsChange> {
        lasting_git_ops_change(command, None, None)
    }

    #[test]
    fn a_long_text_is_capped_with_an_ellipsis_in_utf16_units() {
        assert_eq!(capped("checkout", 8), "checkout");
        assert_eq!(capped("checkout", 5), "chec…");
        // An emoji is two units: it is kept whole or left out, never split.
        assert_eq!(capped("ab😀cd", 4), "ab…");
        assert_eq!(capped("ab😀cd", 5), "ab😀…");
        assert_eq!(capped("", 0), "");
    }

    #[test]
    fn a_step_number_is_a_whole_number_from_one_javascript_holds_exactly() {
        assert!(is_step_number(1.0));
        assert!(is_step_number(9_007_199_254_740_991.0));
        assert!(!is_step_number(0.0));
        assert!(!is_step_number(-1.0));
        assert!(!is_step_number(1.5));
        assert!(!is_step_number(9_007_199_254_740_992.0));
        assert!(!is_step_number(f64::NAN));
        assert!(!is_step_number(f64::INFINITY));
    }

    #[test]
    fn a_scale_its_argo_cd_owner_puts_back_is_set_in_its_replicas() {
        let owner = argo();
        let change = lasting_git_ops_change(COMMAND, Some(&owner), None);
        assert_eq!(
            change,
            Some(LastingGitOpsChange {
                object_kind: "deployment".to_string(),
                object_name: "checkout".to_string(),
                object_namespace: "shop".to_string(),
                command: COMMAND.to_string(),
                controller: Some(GitOpsController::ArgoCd),
                owner_kind: Some("Application".to_string()),
                owner_name: Some("shop".to_string()),
                owner_namespace: Some("argocd".to_string()),
                sentence: "Scale deployment/checkout in namespace shop to 4 replicas".to_string(),
                target: Some(DeclaredCodeTarget {
                    resource_type: "deployment/checkout".to_string(),
                    attribute: "spec.replicas".to_string(),
                }),
            })
        );
    }

    #[test]
    fn what_verification_watched_names_the_change_and_its_field() {
        let mut watched = watch(vec![
            field("spec.replicas", Some("2"), Some("4")),
            field("metadata.labels.tier", None, Some("web")),
        ]);
        watched.put_back_at = Some("2026-12-17T08:02:10.000Z".to_string());
        watched.put_back_fields = vec!["metadata.labels.tier".to_string()];
        let change = lasting_git_ops_change(COMMAND, None, Some(&watched));
        let change = change.as_ref();
        assert_eq!(
            change.map(|change| change.sentence.as_str()),
            Some("Set spec.replicas to 4 on deployment/checkout in namespace shop")
        );
        // The field found put back first, then the first watched.
        assert_eq!(
            change.and_then(|change| change.target.clone()),
            Some(DeclaredCodeTarget {
                resource_type: "deployment/checkout".to_string(),
                attribute: "metadata.labels.tier".to_string(),
            })
        );
        watched.put_back_fields = vec![String::new()];
        assert_eq!(
            field_attribute(COMMAND, Some(&watched)),
            Some("spec.replicas".to_string())
        );
        // A field the fix removed says nothing it set: the command says what it did.
        let removed = watch(vec![field("spec.replicas", Some("2"), None)]);
        assert_eq!(
            lasting_git_ops_change(COMMAND, None, Some(&removed)).map(|change| change.sentence),
            Some("Scale deployment/checkout in namespace shop to 4 replicas".to_string())
        );
    }

    #[test]
    fn each_verb_is_said_in_its_own_words() {
        let sentence = |command: &str| change_of(command).map(|change| change.sentence);
        assert_eq!(
            sentence("kubectl scale deploy/web --replicas= -n shop"),
            Some("Scale deployment/web in namespace shop".to_string())
        );
        assert_eq!(
            sentence("kubectl scale deployment/web --replicas 3"),
            Some("Scale deployment/web".to_string())
        );
        assert_eq!(
            sentence("kubectl rollout undo deployment/web -n shop"),
            Some("Roll back deployment/web in namespace shop to the previous revision".to_string())
        );
        assert_eq!(
            sentence("kubectl set image deployment/web web=shop:2 -n shop"),
            Some("Update container image on deployment/web in namespace shop".to_string())
        );
        assert_eq!(
            sentence("kubectl set resources deployment/web --limits=cpu=200m"),
            Some("Update container resources on deployment/web".to_string())
        );
        assert_eq!(
            sentence("kubectl set env deployment/web LOG_LEVEL=debug"),
            Some("Update container environment on deployment/web".to_string())
        );
        assert_eq!(
            sentence("kubectl label deployment/web tier=web"),
            Some("Apply the kubectl change to deployment/web".to_string())
        );
        let target = |command: &str| {
            change_of(command)
                .and_then(|change| change.target)
                .map(|target| target.attribute)
        };
        assert_eq!(
            target("kubectl set image deployment/web web=shop:2"),
            Some("spec.template.spec.containers[].image".to_string())
        );
        assert_eq!(
            target("kubectl set resources deployment/web --limits=cpu=200m"),
            Some("spec.template.spec.containers[].resources".to_string())
        );
        assert_eq!(
            target("kubectl set env deployment/web A=b"),
            Some("spec.template.spec.containers[].env".to_string())
        );
        assert_eq!(
            target("kubectl rollout undo deployment/web"),
            Some("spec.template".to_string())
        );
        assert_eq!(target("kubectl label deployment/web tier=web"), None);
    }

    #[test]
    fn a_command_that_names_no_one_object_has_no_lasting_change() {
        assert_eq!(change_of("kubectl get pods -n shop"), None);
        assert_eq!(
            change_of("kubectl scale deployment --all --replicas=2"),
            None
        );
        assert_eq!(change_of("not kubectl at all '"), None);
    }

    #[test]
    fn a_step_lasts_where_its_owner_or_verification_says_it_does_not() {
        let mut owner = argo();
        assert!(is_lasting_git_ops_kubectl_command(true, Some(&owner), None));
        assert!(!is_lasting_git_ops_kubectl_command(
            false,
            Some(&owner),
            None
        ));
        owner.puts_back = false;
        assert!(!is_lasting_git_ops_kubectl_command(
            true,
            Some(&owner),
            None
        ));
        let mut watched = watch(vec![field("spec.replicas", Some("2"), Some("4"))]);
        assert!(!is_lasting_git_ops_kubectl_command(
            true,
            Some(&owner),
            Some(&watched)
        ));
        watched.put_back_at = Some("2026-12-17T08:02:10.000Z".to_string());
        assert!(is_lasting_git_ops_kubectl_command(
            true,
            None,
            Some(&watched)
        ));
    }

    const INSTRUCTIONS: &str = "Instructions:\n- Locate the Kubernetes manifest, Helm chart values file (`values*.yaml`), Flux `HelmRelease`/`Kustomization`, Argo CD `Application`, or Kustomize overlay declaring this workload and environment.\n- Apply only the declared-field change corresponding to the kubectl command above, scoped to this workload and environment. Do not modify unrelated services or environments.\n- If the field is intentionally managed by an autoscaler (HPA/VPA) or ignored by the GitOps controller rather than declared in git, change nothing and explain why.";

    #[test]
    fn a_person_asks_for_the_change_their_argo_cd_owner_reconciles() -> Result<(), String> {
        let owner = argo();
        let change =
            lasting_git_ops_change(COMMAND, Some(&owner), None).ok_or("a lasting change")?;
        let request = git_ops_declared_code_change_request(
            &change,
            Some(&owner),
            None,
            RequestReason::Manual,
            false,
            &[],
            false,
        );
        assert_eq!(
            request,
            format!(
                "Scale deployment/checkout in namespace shop to 4 replicas, in the GitOps configuration (Argo CD Application \"shop\" (namespace argocd)) that declares it, and open a pull request with that change.\n\nOneUptime AI proposed `{COMMAND}` on the live cluster, but Argo CD Application \"shop\" (namespace argocd) declares deployment/checkout and reconciles declared fields back to git. Treat any live change as temporary — the lasting fix is the same change in git (the manifest, Helm values or Kustomize overlay it is built from).\n\nKubernetes workload:\n- object: deployment/checkout\n- namespace: shop\n- GitOps controller: Argo CD Application \"shop\" (namespace argocd)\n- ownership marker: annotation argocd.argoproj.io/tracking-id\n\n{INSTRUCTIONS}"
            )
        );
        let ran = git_ops_declared_code_change_request(
            &change,
            Some(&owner),
            None,
            RequestReason::Triggered(LastingFixReason::TemporaryMutation),
            true,
            &[],
            false,
        );
        assert!(ran.contains("\n\nOneUptime AI ran `kubectl scale"), "{ran}");
        Ok(())
    }

    #[test]
    fn a_change_verification_found_put_back_says_what_it_saw() -> Result<(), String> {
        let mut watched = watch(vec![
            field("spec.replicas", Some("2"), Some("4")),
            field("metadata.labels.tier", None, None),
        ]);
        watched.put_back_at = Some("2026-12-17T08:02:10.000Z".to_string());
        watched.put_back_fields = vec!["spec.replicas".to_string()];
        let change =
            lasting_git_ops_change(COMMAND, None, Some(&watched)).ok_or("a lasting change")?;
        let paths = vec![
            "deploy/checkout/deployment.yaml".to_string(),
            " ".to_string(),
            "deploy/checkout/values.yaml".to_string(),
        ];
        let request = git_ops_declared_code_change_request(
            &change,
            None,
            Some(&watched),
            RequestReason::Triggered(LastingFixReason::ControllerPutBack),
            true,
            &paths,
            true,
        );
        assert_eq!(
            request,
            format!(
                "Set spec.replicas to 4 on deployment/checkout in namespace shop, in the GitOps configuration (a GitOps controller) that declares it, and open a pull request with that change.\n\nOneUptime AI ran `{COMMAND}` on the live cluster, and verification observed that a GitOps controller put the changed field(s) back to what git declares. Because live kubectl changes do not last under controller reconciliation, the lasting fix is the same change in git (the Kubernetes manifest, Helm values, or Kustomize overlay that declares it).\n\nKubernetes workload:\n- object: deployment/checkout\n- namespace: shop\n\nObserved field change(s) from the kubectl fix:\n- `spec.replicas`: 2 -> 4 (reverted by controller)\n- `metadata.labels.tier`: (not set) -> (removed)\n\nLikely files in this repository:\n- `deploy/checkout/deployment.yaml`\n- `deploy/checkout/values.yaml`\n\n{INSTRUCTIONS}\n- Keep the pull request title and description strictly focused on the technical Kubernetes/GitOps configuration change; do not include private incident or alert details."
            )
        );
        Ok(())
    }

    #[test]
    fn a_deleted_object_the_controller_made_again_is_said_as_drift() -> Result<(), String> {
        let mut watched = watch(Vec::new());
        watched.deleted = true;
        let command = "kubectl delete deployment/checkout -n shop";
        let change =
            lasting_git_ops_change(command, None, Some(&watched)).ok_or("a lasting change")?;
        let long_path = "p".repeat(300);
        let request = git_ops_declared_code_change_request(
            &change,
            None,
            Some(&watched),
            RequestReason::Manual,
            false,
            std::slice::from_ref(&long_path),
            false,
        );
        assert!(
            request.contains("\n\nObserved drift: deployment/checkout was deleted by the kubectl fix and recreated by the controller.\n"),
            "{request}"
        );
        assert!(
            request.contains(&format!("\n- `{}…`\n", "p".repeat(239))),
            "{request}"
        );
        assert!(
            !request.contains("Keep the pull request title"),
            "{request}"
        );
        Ok(())
    }

    #[test]
    fn a_tasks_context_names_the_fix_and_its_step() -> Result<(), uuid::Error> {
        let fix = Uuid::parse_str("5d1b1c64-5f1f-4d1a-9a52-0d1f3a7d9b11")?;
        let context = DeclaredCodeChangeTaskContext {
            suggestion_id: fix,
            sequence: 2,
            resource_type: "KubernetesCluster".to_string(),
            resource_id: String::new(),
            command: COMMAND.to_string(),
            managed_as_code: "GitOps".to_string(),
        };
        let stored = context.to_json();
        assert_eq!(
            stored,
            json!({
                "suggestionId": "5d1b1c64-5f1f-4d1a-9a52-0d1f3a7d9b11",
                "sequence": 2,
                "resourceType": "KubernetesCluster",
                "resourceId": "",
                "command": COMMAND,
                "managedAsCode": "GitOps",
            })
        );
        assert_eq!(
            read_declared_code_change_task_context(Some(&stored)),
            Some(context.clone())
        );
        // A step written as 2.0 is step 2; what it keeps of the change may be missing.
        let sparse = json!({ "suggestionId": fix.to_string().to_uppercase(), "sequence": 2.0 });
        assert_eq!(
            read_declared_code_change_task_context(Some(&sparse)),
            Some(DeclaredCodeChangeTaskContext {
                resource_type: String::new(),
                command: String::new(),
                managed_as_code: String::new(),
                ..context
            })
        );
        for refused in [
            json!(null),
            json!([stored.clone()]),
            json!({ "suggestionId": "not-an-id", "sequence": 1 }),
            json!({ "suggestionId": fix.simple().to_string(), "sequence": 1 }),
            json!({ "suggestionId": fix.to_string(), "sequence": 0 }),
            json!({ "suggestionId": fix.to_string(), "sequence": 1.5 }),
            json!({ "suggestionId": fix.to_string(), "sequence": "1" }),
            json!({ "suggestionId": fix.to_string() }),
        ] {
            assert_eq!(
                read_declared_code_change_task_context(Some(&refused)),
                None,
                "{refused}"
            );
        }
        assert_eq!(read_declared_code_change_task_context(None), None);
        Ok(())
    }

    #[test]
    fn a_cloud_change_that_sets_a_declared_value_lasts_and_others_do_not() {
        let arn = "arn:aws:ecs:us-east-1:123456789012:service/prod/checkout";
        let change =
            lasting_cloud_change("AwsAccount", &format!("cloud scale-out {arn} --count 4"));
        assert_eq!(
            change.as_ref().map(|change| (
                change.operation.as_str(),
                change.kind.as_str(),
                change.resource_id.as_str(),
                change.resource_name.as_str(),
                change.value.as_str(),
                change.sentence.as_str(),
                change.kind_name.as_str(),
            )),
            Some((
                "scale-out",
                "ecs-service",
                arn,
                "checkout",
                "4",
                "Scale the ECS service checkout out to 4 tasks",
                "ECS service",
            ))
        );
        // A restart leaves nothing for the next apply to undo; a read, and another resource's
        // command, change nothing.
        assert_eq!(
            lasting_cloud_change("AwsAccount", &format!("cloud restart-service {arn}")),
            None
        );
        assert_eq!(
            lasting_cloud_change("AwsAccount", "aws ecs update-service"),
            None
        );
        assert_eq!(
            lasting_cloud_change("Host", &format!("cloud scale-out {arn} --count 4")),
            None
        );
    }

    fn checkout_scale() -> LastingCloudChange {
        LastingCloudChange {
            provider: CloudProvider::Aws,
            operation: "scale-out".to_string(),
            kind: "ecs-service".to_string(),
            resource_id: "arn:aws:ecs:us-east-1:123456789012:service/prod/checkout".to_string(),
            resource_name: "checkout".to_string(),
            value: "4".to_string(),
            sentence: "Scale the ECS service checkout out to 4 tasks".to_string(),
            kind_name: "ECS service".to_string(),
        }
    }

    #[test]
    fn each_kind_of_code_keeps_a_scale_where_the_guide_says() {
        let change = checkout_scale();
        let target = |kind| declared_code_target(&change, kind).map(|target| target.attribute);
        assert_eq!(
            target(DeclaredCodeKind::Terraform).as_deref(),
            Some("desired_count")
        );
        assert_eq!(
            target(DeclaredCodeKind::CloudFormation).as_deref(),
            Some("DesiredCount")
        );
        assert_eq!(
            target(DeclaredCodeKind::Pulumi).as_deref(),
            Some("desiredCount")
        );
        // The guide does not know where Bicep or Crossplane keep an ECS service's count.
        assert_eq!(target(DeclaredCodeKind::Bicep), None);
        assert_eq!(target(DeclaredCodeKind::Crossplane), None);
    }

    #[test]
    fn the_request_says_the_resource_the_change_and_where_the_code_keeps_it() {
        let change = checkout_scale();
        let resource = DeclaredResourceFacts {
            provider_resource_id: change.resource_id.clone(),
            name: String::new(),
            tags: vec![("team".to_string(), "shop".to_string())],
        };
        let stack = DeclaredCode {
            kind: DeclaredCodeKind::CloudFormation,
            name: "CloudFormation".to_string(),
            stack_name: Some("shop-prod".to_string()),
        };
        let request = declared_code_change_request(
            &change,
            &stack,
            &resource,
            "cloud scale-out arn --count 4",
            None,
            false,
        );
        assert_eq!(
            request.lines().collect::<Vec<_>>(),
            [
                "Scale the ECS service checkout out to 4 tasks, in the CloudFormation stack \"shop-prod\" code that declares it, and open a pull request with that change.",
                "",
                "OneUptime AI proposed this change on the live resource as `cloud scale-out arn --count 4`. The resource is declared as code, so the next apply puts back whatever the code says: the code must say the same.",
                "",
                "The resource:",
                "- id: arn:aws:ecs:us-east-1:123456789012:service/prod/checkout",
                "- name: checkout",
                "- CloudFormation stack: shop-prod",
                "- tags: team=shop",
                "",
                "In CloudFormation, the value is most likely the `DesiredCount` of the `AWS::ECS::Service` that declares this resource: set it to 4.",
                "Find the resource by its name, id or tags. Change that one value and nothing else. If the code takes the value from a variable, change the value for this resource's environment only. If the value is not the code's to set - it comes from autoscaling, the code ignores changes to it, or another resource sets it - change nothing, and say where it comes from instead.",
            ]
        );
        // The AWS CDK is named without its "the"; a kind the guide has no target for is told to
        // find the value itself.
        let cdk = DeclaredCode {
            kind: DeclaredCodeKind::Bicep,
            name: "the AWS CDK".to_string(),
            stack_name: None,
        };
        let request = declared_code_change_request(&change, &cdk, &resource, "c", Some("2"), true);
        assert!(request.starts_with(
            "Scale the ECS service checkout out to 4 tasks, in the AWS CDK code that declares it"
        ));
        assert!(request
            .contains("OneUptime AI made this change on the live resource as `c`, replacing 2."));
        assert!(
            request.contains("Find the value this change sets in the Bicep code, and set it to 4.")
        );
    }
}

#[cfg(test)]
#[path = "declared_code_change_tests.rs"]
mod coverage_tests;
