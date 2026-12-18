//! The cloud command policy (Node's `CloudCommandPolicy.ts`): tiers the closed catalog of cloud
//! operations (never a free-form aws, az or gcloud command) a Cloud AI agent runs on an AWS
//! account, an Azure subscription or a Google Cloud project.
//!
//! A command is `cloud <operation> [RESOURCE] [--flag value]...`, read by the catalog's grammar
//! ([`parse_cloud_command`]) for the cloud the resource type names - the same parse the agent's
//! executor uses to decide what to run, so the policy and the runner can never read one argv two
//! ways. Whatever the grammar does not read as exactly one catalog operation on one resource is
//! Denied, with a reason that names what IS available.
//!
//! Tiers come from the catalog, per kind of resource: every read is Read, and so is a dry run of
//! a change (`cloud dry-run <change> ...`), which changes nothing; restart-service on an ECS
//! service, start-instance and scale-out are SafeWrite; the rest are RiskyWrite, and
//! fail-over-database, stop-instance and redrive-queue always ask a person. A change's target is
//! the resource's id (lowercased for Azure), the form the agent's protected targets and
//! `ONEUPTIME_AI_WRITE_TARGETS` globs are matched against.
//!
//! One policy per cloud, so the dispatcher's per-type lookup hands each cloud's resource type
//! the grammar and the guides of its own cloud.

use crate::cloud_catalog::{
    get_cloud_read_command_guide, get_cloud_resource_kind, get_cloud_write_command_guide,
    get_cloud_write_target, parse_cloud_command, CloudProvider, ParsedCloudCommand, CLOUD_PROGRAM,
};
use crate::core::{denied_result, render_resource_display_command, ResourceCommandPolicyResult};
use crate::policy::ResourceToolPolicy;
use crate::types::ResourceCommandTier;

/// "one ECS service", "this AWS account": what the command acts on, in words.
fn describe_subject(command: &ParsedCloudCommand) -> String {
    let Some(resource) = &command.resource else {
        return format!("this {} account", command.provider.name());
    };
    get_cloud_resource_kind(command.provider, resource.kind).map_or_else(
        || "one resource".to_string(),
        |kind| format!("one {}", kind.display_name),
    )
}

fn describe_tier(command: &ParsedCloudCommand) -> String {
    let spec = &command.kind_spec;
    let name = format!("cloud {}", command.operation.name);
    // A dry run reads; what it reads about is the change it checks.
    if let Some(change) = &command.dry_run_of {
        return format!(
            "{name} {} changes nothing: the Cloud AI agent checks that change on {} as it would make it and reads the value it would replace, then stops before {}",
            change.operation.name,
            describe_subject(change),
            change.kind_spec.api_call
        );
    }
    match spec.tier {
        ResourceCommandTier::Read => format!(
            "{name} is a live read that changes nothing: it {} ({})",
            command.operation.summary, spec.api_call
        ),
        ResourceCommandTier::SafeWrite => format!(
            "{name} changes {} only, with {}: it {}",
            describe_subject(command),
            spec.api_call,
            command.operation.summary
        ),
        _ => format!(
            "{name} changes {} only, with {}{}: it {}",
            describe_subject(command),
            spec.api_call,
            if spec.requires_human {
                ", and a person always approves it"
            } else {
                ""
            },
            command.operation.summary
        ),
    }
}

/// The verdict on one argv (`evaluateCloudArgv`).
fn evaluate_cloud_argv(provider: CloudProvider, argv: &[String]) -> ResourceCommandPolicyResult {
    let command = match parse_cloud_command(provider, argv) {
        Ok(command) => command,
        Err(problem) => return denied_result(argv, problem),
    };
    let tier = command.kind_spec.tier;
    if !matches!(
        tier,
        ResourceCommandTier::Read
            | ResourceCommandTier::SafeWrite
            | ResourceCommandTier::RiskyWrite
    ) {
        return denied_result(
            argv,
            format!("cloud {} is not allowed", command.operation.name),
        );
    }
    let is_write = tier != ResourceCommandTier::Read;
    // A change always names its one resource; fail closed if it somehow did not.
    if is_write && command.resource.is_none() {
        return denied_result(
            argv,
            format!(
                "cloud {} must name the one resource it changes",
                command.operation.name
            ),
        );
    }
    let mut display = vec![CLOUD_PROGRAM.to_string()];
    display.extend(command.canonical_args.iter().cloned());
    ResourceCommandPolicyResult {
        tier,
        reason: describe_tier(&command),
        program: CLOUD_PROGRAM.to_string(),
        args: command.canonical_args.clone(),
        verb: command.operation.name.to_string(),
        display_command: render_resource_display_command(&display),
        targets: match (&command.resource, is_write) {
            (Some(resource), true) => vec![get_cloud_write_target(resource)],
            _ => Vec::new(),
        },
        requires_human: is_write && command.kind_spec.requires_human,
    }
}

/// One cloud's policy (`buildCloudCommandPolicy`).
#[derive(Debug)]
pub struct CloudCommandPolicy {
    provider: CloudProvider,
    name: &'static str,
    stand_ins: &'static [&'static str],
}

impl ResourceToolPolicy for CloudCommandPolicy {
    fn name(&self) -> &'static str {
        self.name
    }

    fn programs(&self) -> &'static [&'static str] {
        &[CLOUD_PROGRAM]
    }

    fn read_command_guide(&self) -> String {
        get_cloud_read_command_guide(self.provider)
    }

    fn write_command_guide(&self) -> String {
        get_cloud_write_command_guide(self.provider)
    }

    fn allowlist_stand_ins(&self) -> &'static [&'static str] {
        self.stand_ins
    }

    fn evaluate_argv(&self, argv: &[String]) -> ResourceCommandPolicyResult {
        evaluate_cloud_argv(self.provider, argv)
    }
}

/// AWS (`AwsCloudCommandPolicy`).
pub static AWS_CLOUD_COMMAND_POLICY: CloudCommandPolicy = CloudCommandPolicy {
    provider: CloudProvider::Aws,
    name: "cloud-aws",
    stand_ins: AWS_STAND_INS,
};

/// Azure (`AzureCloudCommandPolicy`).
pub static AZURE_CLOUD_COMMAND_POLICY: CloudCommandPolicy = CloudCommandPolicy {
    provider: CloudProvider::Azure,
    name: "cloud-azure",
    stand_ins: AZURE_STAND_INS,
};

/// Google Cloud (`GcpCloudCommandPolicy`).
pub static GCP_CLOUD_COMMAND_POLICY: CloudCommandPolicy = CloudCommandPolicy {
    provider: CloudProvider::Gcp,
    name: "cloud-gcp",
    stand_ins: GCP_STAND_INS,
};

// Resource ids an allowlist entry's `*` is tried as (two of each kind a change works on), so
// `cloud restart-service *` can be seen to be a valid entry - and a broad one, as it changes
// whichever service it names (`ALLOWLIST_STAND_INS`).
const AWS_STAND_INS: &[&str] = &[
    "arn:aws:ecs:us-east-1:123456789012:service/stand-in/service-1",
    "arn:aws:ec2:us-east-1:123456789012:instance/i-00000000000000001",
    "arn:aws:rds:us-east-1:123456789012:db:stand-in-1",
    "arn:aws:rds:us-east-1:123456789012:cluster:stand-in-1",
    "arn:aws:autoscaling:us-east-1:123456789012:autoScalingGroup:00000000-0000-0000-0000-000000000001:autoScalingGroupName/stand-in-1",
    "arn:aws:lambda:us-east-1:123456789012:function:stand-in-1",
    "arn:aws:lambda:us-east-1:123456789012:function:stand-in:alias-1",
    "arn:aws:sqs:us-east-1:123456789012:stand-in-1",
    "arn:aws:apprunner:us-east-1:123456789012:service/stand-in-1/00000000000000000000000000000001",
    "arn:aws:elasticbeanstalk:us-east-1:123456789012:environment/stand-in/stand-in-1",
    "arn:aws:ecs:us-east-1:123456789012:service/stand-in/service-2",
    "arn:aws:ec2:us-east-1:123456789012:instance/i-00000000000000002",
    "arn:aws:rds:us-east-1:123456789012:db:stand-in-2",
    "arn:aws:rds:us-east-1:123456789012:cluster:stand-in-2",
    "arn:aws:autoscaling:us-east-1:123456789012:autoScalingGroup:00000000-0000-0000-0000-000000000002:autoScalingGroupName/stand-in-2",
    "arn:aws:lambda:us-east-1:123456789012:function:stand-in-2",
    "arn:aws:lambda:us-east-1:123456789012:function:stand-in:alias-2",
    "arn:aws:sqs:us-east-1:123456789012:stand-in-2",
    "arn:aws:apprunner:us-east-1:123456789012:service/stand-in-2/00000000000000000000000000000002",
    "arn:aws:elasticbeanstalk:us-east-1:123456789012:environment/stand-in/stand-in-2",
];
const AZURE_STAND_INS: &[&str] = &[
    "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/stand-in/providers/Microsoft.Web/sites/site-1",
    "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/stand-in/providers/Microsoft.Web/serverfarms/plan-1",
    "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/stand-in/providers/Microsoft.App/containerApps/app-1",
    "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/stand-in/providers/Microsoft.ContainerInstance/containerGroups/group-1",
    "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/stand-in/providers/Microsoft.Compute/virtualMachines/vm-1",
    "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/stand-in/providers/Microsoft.Compute/virtualMachineScaleSets/vmss-1",
    "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/stand-in/providers/Microsoft.DBforPostgreSQL/flexibleServers/pg-1",
    "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/stand-in/providers/Microsoft.DBforMySQL/flexibleServers/mysql-1",
    "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/stand-in/providers/Microsoft.Sql/servers/sql/failoverGroups/group-1",
    "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/stand-in/providers/Microsoft.Web/sites/site-2",
    "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/stand-in/providers/Microsoft.Web/serverfarms/plan-2",
    "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/stand-in/providers/Microsoft.App/containerApps/app-2",
    "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/stand-in/providers/Microsoft.ContainerInstance/containerGroups/group-2",
    "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/stand-in/providers/Microsoft.Compute/virtualMachines/vm-2",
    "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/stand-in/providers/Microsoft.Compute/virtualMachineScaleSets/vmss-2",
    "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/stand-in/providers/Microsoft.DBforPostgreSQL/flexibleServers/pg-2",
    "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/stand-in/providers/Microsoft.DBforMySQL/flexibleServers/mysql-2",
    "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/stand-in/providers/Microsoft.Sql/servers/sql/failoverGroups/group-2",
];
const GCP_STAND_INS: &[&str] = &[
    "//compute.googleapis.com/projects/stand-in/zones/us-central1-a/instances/vm-1",
    "//compute.googleapis.com/projects/stand-in/zones/us-central1-a/instanceGroupManagers/group-1",
    "//run.googleapis.com/projects/stand-in/locations/us-central1/services/service-1",
    "//cloudsql.googleapis.com/projects/stand-in/instances/sql-1",
    "//appengine.googleapis.com/apps/stand-in/services/service-1",
    "//compute.googleapis.com/projects/stand-in/zones/us-central1-a/instances/vm-2",
    "//compute.googleapis.com/projects/stand-in/zones/us-central1-a/instanceGroupManagers/group-2",
    "//run.googleapis.com/projects/stand-in/locations/us-central1/services/service-2",
    "//cloudsql.googleapis.com/projects/stand-in/instances/sql-2",
    "//appengine.googleapis.com/apps/stand-in/services/service-2",
];
