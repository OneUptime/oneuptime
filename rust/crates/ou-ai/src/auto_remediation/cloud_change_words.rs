//! A cloud change in plain words (Node's `Utils/AiRemediation/CloudChangeWords`), in English as
//! the server says it.
//!
//! `cloud scale-out arn:aws:ecs:us-east-1:123456789012:service/prod/checkout-api --count 8` is
//! exact - it is what runs and what a person approves - but it reads like a command, and the
//! resource it changes hides at the end of an ARN. So one sentence goes above it: "Scale the ECS
//! service checkout-api out to 8 tasks". The sentence is read from the command by the catalog's
//! own grammar, never from the model's words, so it can only ever say what the command does.
//! None for a command the catalog does not read as a change.

use ou_resource_policy::cloud_catalog::{
    parse_cloud_command, CloudParamValue, CloudProvider, ParsedCloudCommand, ParsedCloudResource,
};
use ou_resource_policy::core::tokenize_resource_command;

/// A cloud change, in words (`CloudChangeWords`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudChangeWords {
    /// The catalog's operation: "scale-out".
    pub operation: String,
    /// The kind of resource, as the sentences name it: "ECS service".
    pub kind_name: String,
    /// The resource, by the short name its id carries: "checkout-api".
    pub resource_name: String,
    /// The sentence.
    pub sentence: String,
}

/// The catalog's kinds of resource, as the sentences name them (`CLOUD_KIND_WORDS`).
fn kind_words(provider: CloudProvider, kind: &str) -> Option<&'static str> {
    let words = match (provider, kind) {
        (CloudProvider::Aws, "ecs-service") => "ECS service",
        (CloudProvider::Aws, "ec2-instance") => "EC2 instance",
        (CloudProvider::Aws, "rds-instance") => "RDS instance",
        (CloudProvider::Aws, "rds-cluster") => "Aurora cluster",
        (CloudProvider::Aws, "autoscaling-group") => "Auto Scaling group",
        (CloudProvider::Aws, "lambda-function") => "Lambda function",
        (CloudProvider::Aws, "lambda-alias") => "Lambda alias",
        (CloudProvider::Aws, "sqs-queue") => "SQS queue",
        (CloudProvider::Aws, "elb-target-group") => "target group",
        (CloudProvider::Aws, "elb-load-balancer") => "load balancer",
        (CloudProvider::Aws, "apprunner-service") => "App Runner service",
        (CloudProvider::Aws, "beanstalk-environment") => "Elastic Beanstalk environment",
        (CloudProvider::Azure, "app-service") => "App Service or Function App",
        (CloudProvider::Azure, "app-service-plan") => "App Service plan",
        (CloudProvider::Azure, "container-app") => "Container App",
        (CloudProvider::Azure, "container-group") => "container group",
        (CloudProvider::Azure, "virtual-machine") => "Azure virtual machine",
        (CloudProvider::Azure, "vm-scale-set") => "VM scale set",
        (CloudProvider::Azure, "postgresql-flexible-server") => "PostgreSQL flexible server",
        (CloudProvider::Azure, "mysql-flexible-server") => "MySQL flexible server",
        (CloudProvider::Azure, "sql-failover-group") => "SQL failover group",
        (CloudProvider::Gcp, "compute-instance") => "Compute Engine VM",
        (CloudProvider::Gcp, "cloud-run-service") => "Cloud Run service",
        (CloudProvider::Gcp, "managed-instance-group") => "managed instance group",
        (CloudProvider::Gcp, "cloud-sql-instance") => "Cloud SQL instance",
        (CloudProvider::Gcp, "app-engine-service") => "App Engine service",
        _ => return None,
    };
    Some(words)
}

/// What a scale counts, by kind (`SCALE_UNITS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScaleUnit {
    Tasks,
    Instances,
    /// The instances kept warm.
    MinimumInstances,
}

fn scale_unit(provider: CloudProvider, kind: &str) -> Option<ScaleUnit> {
    match (provider, kind) {
        (CloudProvider::Aws, "ecs-service") => Some(ScaleUnit::Tasks),
        (CloudProvider::Aws, "autoscaling-group")
        | (CloudProvider::Azure, "app-service-plan" | "vm-scale-set")
        | (CloudProvider::Gcp, "managed-instance-group" | "app-engine-service") => {
            Some(ScaleUnit::Instances)
        }
        (CloudProvider::Gcp, "cloud-run-service") => Some(ScaleUnit::MinimumInstances),
        _ => None,
    }
}

/// The longest name a sentence shows; the command under it is whole (`MAX_SHOWN_NAME_LENGTH`).
const MAX_SHOWN_NAME_LENGTH: usize = 96;

/// `text`, cut to [`MAX_SHOWN_NAME_LENGTH`] UTF-16 units with "..." (`shown`).
fn shown(text: &str) -> String {
    if ou_model_hooks::js::length(text) > MAX_SHOWN_NAME_LENGTH {
        format!(
            "{}...",
            ou_model_hooks::js::slice(text, MAX_SHOWN_NAME_LENGTH)
        )
    } else {
        text.to_string()
    }
}

/// The short name a resource's id carries (`getCloudResourceShortName`): an ECS service's or a
/// database's name, an EC2 instance's id, a Lambda function (and its alias), a queue - else the
/// id's last word.
pub fn cloud_resource_short_name(resource: &ParsedCloudResource) -> String {
    let function = resource.part("functionName");
    if !function.is_empty() {
        let alias = resource.part("alias");
        return shown(&if alias.is_empty() {
            function.to_string()
        } else {
            format!("{function}:{alias}")
        });
    }
    let name = [
        resource.part("name"),
        resource.part("instanceId"),
        resource.part("queueName"),
    ]
    .into_iter()
    .find(|name| !name.is_empty());
    if let Some(name) = name {
        return shown(name);
    }
    let last = resource
        .id
        .split(['/', ':'])
        .next_back()
        .filter(|word| !word.is_empty())
        .unwrap_or(&resource.id);
    shown(last)
}

/// A whole number from 1 (`readCount`).
fn count_of(value: Option<&CloudParamValue>) -> Option<u32> {
    match value {
        Some(CloudParamValue::Number(count)) if *count > 0 => Some(*count),
        _ => None,
    }
}

/// `count` of `one`, or of `other` (`translatePlural` in English).
fn plural(count: u32, one: &str, other: &str) -> String {
    if count == 1 {
        one.to_string()
    } else {
        other.to_string()
    }
}

/// `describeParsedChange`.
fn describe_parsed(command: &ParsedCloudCommand) -> Option<CloudChangeWords> {
    let resource = command.resource.as_ref()?;
    let kind = resource.kind?;
    let kind_name = kind_words(resource.provider, kind)?;
    let name = cloud_resource_short_name(resource);
    let operation = command.operation.name;
    let flag = |key: &str| command.flags.get(key);
    let sentence = match operation {
        "restart-service" => format!("Restart the {kind_name} {name}"),
        "start-instance" => format!("Start the {kind_name} {name}"),
        "reboot-instance" => format!("Reboot the {kind_name} {name}"),
        "stop-instance" => format!("Stop the {kind_name} {name}"),
        "fail-over-database" => format!("Fail the {kind_name} {name} over to its standby"),
        "redrive-queue" => {
            format!("Move the messages of the {kind_name} {name} back to the queue they came from")
        }
        "scale-out" | "scale-in" => {
            let count = count_of(flag("count"))?;
            let unit = scale_unit(resource.provider, kind)?;
            let direction = if operation == "scale-out" {
                "out"
            } else {
                "in"
            };
            match unit {
                ScaleUnit::Tasks => format!(
                    "Scale the {kind_name} {name} {direction} to {count} {}",
                    plural(count, "task", "tasks")
                ),
                ScaleUnit::Instances => format!(
                    "Scale the {kind_name} {name} {direction} to {count} {}",
                    plural(count, "instance", "instances")
                ),
                ScaleUnit::MinimumInstances => format!(
                    "{} the minimum of the {kind_name} {name} to {count} {}",
                    if operation == "scale-out" {
                        "Raise"
                    } else {
                        "Lower"
                    },
                    plural(count, "instance", "instances")
                ),
            }
        }
        "roll-back-service" => match (flag("slot"), flag("to")) {
            (Some(CloudParamValue::Word(slot)), _) if !slot.is_empty() => format!(
                "Swap the {kind_name} {name} with its {} slot, back to the version before",
                shown(slot)
            ),
            (_, Some(CloudParamValue::Word(to))) if !to.is_empty() => {
                format!("Roll the {kind_name} {name} back to {}", shown(to))
            }
            _ => format!("Roll the {kind_name} {name} back to the version before"),
        },
        "set-concurrency" => match flag("value") {
            Some(CloudParamValue::Number(count)) if *count > 0 => format!(
                "Let at most {count} {} of the {kind_name} {name} run at once",
                plural(*count, "copy", "copies")
            ),
            Some(CloudParamValue::Word(word)) if word == "none" => {
                format!("Remove the limit on how many copies of the {kind_name} {name} run at once")
            }
            _ => return None,
        },
        _ => return None,
    };
    Some(CloudChangeWords {
        operation: operation.to_string(),
        kind_name: kind_name.to_string(),
        resource_name: name,
        sentence,
    })
}

/// The `cloud` command `command` of a resource of type `resource_type` (the agent's:
/// `AwsAccount`, `AzureSubscription`, `GoogleCloudProject`), read by the catalog's grammar; none
/// for any other type, or a command that does not parse.
pub fn parse_cloud_change(resource_type: &str, command: &str) -> Option<ParsedCloudCommand> {
    let resource_type = ou_resource_policy::AiResourceType::parse(resource_type)?;
    let provider = CloudProvider::of(resource_type)?;
    let argv = tokenize_resource_command(command).ok()?;
    parse_cloud_command(provider, &argv).ok()
}

/// `describeCloudChange`: a cloud change in plain words, or none for anything that is not a
/// change of the catalog - a read, a dry run, another resource's command, a command that does
/// not parse.
pub fn describe_cloud_change(resource_type: &str, command: &str) -> Option<CloudChangeWords> {
    describe_parsed(&parse_cloud_change(resource_type, command)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ECS: &str = "arn:aws:ecs:us-east-1:123456789012:service/prod/checkout-api";

    fn sentence(resource_type: &str, command: &str) -> Option<String> {
        describe_cloud_change(resource_type, command).map(|words| words.sentence)
    }

    #[test]
    fn a_scale_names_its_kind_its_resource_and_its_count() {
        let words =
            describe_cloud_change("AwsAccount", &format!("cloud scale-out {ECS} --count 8"));
        assert_eq!(
            words,
            Some(CloudChangeWords {
                operation: "scale-out".to_string(),
                kind_name: "ECS service".to_string(),
                resource_name: "checkout-api".to_string(),
                sentence: "Scale the ECS service checkout-api out to 8 tasks".to_string(),
            })
        );
        assert_eq!(
            sentence("AwsAccount", &format!("cloud scale-in {ECS} --count 1")).as_deref(),
            Some("Scale the ECS service checkout-api in to 1 task")
        );
    }

    #[test]
    fn a_command_that_is_not_a_change_of_the_catalog_has_no_words() {
        // Another resource type's command, a command that does not parse, and a read.
        assert_eq!(
            sentence("Host", &format!("cloud scale-out {ECS} --count 8")),
            None
        );
        assert_eq!(
            sentence("AwsAccount", "aws ecs update-service --desired-count 4"),
            None
        );
        assert_eq!(
            sentence("AwsAccount", &format!("cloud describe {ECS}")),
            None
        );
        assert_eq!(sentence("NoSuchType", "cloud whoami"), None);
    }

    #[test]
    fn a_long_name_is_cut_where_the_sentence_shows_it() {
        assert_eq!(shown("short"), "short");
        let long = "x".repeat(MAX_SHOWN_NAME_LENGTH + 4);
        assert_eq!(
            shown(&long),
            format!("{}...", "x".repeat(MAX_SHOWN_NAME_LENGTH))
        );
    }

    #[test]
    fn counts_are_said_in_the_singular_or_the_plural() {
        assert_eq!(plural(1, "task", "tasks"), "task");
        assert_eq!(plural(2, "task", "tasks"), "tasks");
        assert_eq!(count_of(Some(&CloudParamValue::Number(0))), None);
        assert_eq!(count_of(Some(&CloudParamValue::Number(3))), Some(3));
        assert_eq!(
            count_of(Some(&CloudParamValue::Word("3".to_string()))),
            None
        );
        assert_eq!(count_of(None), None);
    }
}

#[cfg(test)]
#[path = "cloud_change_words_tests.rs"]
mod coverage_tests;
