use ou_code_host::declared_code::DeclaredCodeKind;
use ou_resource_policy::cloud_catalog::CloudProvider;

use super::{code_target_of, declared_code_target, LastingCloudChange};

#[test]
fn code_target_of_covers_all_cloud_providers_operations_and_iac_kinds() {
    use CloudProvider::{Aws, Azure, Gcp};
    use DeclaredCodeKind::{Bicep, CloudFormation, Pulumi, Terraform};

    let expected: &[(&str, CloudProvider, &str, DeclaredCodeKind, &str)] = &[
        ("scale-out", Aws, "ecs-service", Terraform, "desired_count"),
        (
            "scale-in",
            Aws,
            "ecs-service",
            CloudFormation,
            "DesiredCount",
        ),
        ("scale-out", Aws, "ecs-service", Pulumi, "desiredCount"),
        (
            "scale-out",
            Aws,
            "autoscaling-group",
            Terraform,
            "desired_capacity",
        ),
        (
            "scale-in",
            Aws,
            "autoscaling-group",
            CloudFormation,
            "DesiredCapacity",
        ),
        (
            "scale-out",
            Aws,
            "autoscaling-group",
            Pulumi,
            "desiredCapacity",
        ),
        (
            "scale-out",
            Azure,
            "app-service-plan",
            Terraform,
            "worker_count",
        ),
        (
            "scale-out",
            Azure,
            "app-service-plan",
            Bicep,
            "sku.capacity",
        ),
        (
            "scale-in",
            Azure,
            "app-service-plan",
            Pulumi,
            "sku.capacity",
        ),
        ("scale-out", Azure, "vm-scale-set", Terraform, "instances"),
        ("scale-out", Azure, "vm-scale-set", Bicep, "sku.capacity"),
        ("scale-in", Azure, "vm-scale-set", Pulumi, "sku.capacity"),
        (
            "scale-out",
            Gcp,
            "cloud-run-service",
            Terraform,
            "template.scaling.min_instance_count",
        ),
        (
            "scale-in",
            Gcp,
            "cloud-run-service",
            Pulumi,
            "template.scaling.minInstanceCount",
        ),
        (
            "scale-out",
            Gcp,
            "managed-instance-group",
            Terraform,
            "target_size",
        ),
        (
            "scale-in",
            Gcp,
            "managed-instance-group",
            Pulumi,
            "targetSize",
        ),
        (
            "scale-out",
            Gcp,
            "app-engine-service",
            Terraform,
            "manual_scaling.instances",
        ),
        (
            "scale-in",
            Gcp,
            "app-engine-service",
            Pulumi,
            "manualScaling.instances",
        ),
        (
            "set-concurrency",
            Aws,
            "lambda-function",
            Terraform,
            "reserved_concurrent_executions",
        ),
        (
            "set-concurrency",
            Aws,
            "lambda-function",
            CloudFormation,
            "ReservedConcurrentExecutions",
        ),
        (
            "set-concurrency",
            Aws,
            "lambda-function",
            Pulumi,
            "reservedConcurrentExecutions",
        ),
        (
            "set-concurrency",
            Gcp,
            "cloud-run-service",
            Terraform,
            "template.max_instance_request_concurrency",
        ),
        (
            "set-concurrency",
            Gcp,
            "cloud-run-service",
            Pulumi,
            "template.maxInstanceRequestConcurrency",
        ),
        (
            "roll-back-service",
            Aws,
            "ecs-service",
            Terraform,
            "task_definition",
        ),
        (
            "roll-back-service",
            Aws,
            "ecs-service",
            CloudFormation,
            "TaskDefinition",
        ),
        (
            "roll-back-service",
            Aws,
            "ecs-service",
            Pulumi,
            "taskDefinition",
        ),
        (
            "roll-back-service",
            Aws,
            "lambda-alias",
            Terraform,
            "function_version",
        ),
        (
            "roll-back-service",
            Aws,
            "lambda-alias",
            CloudFormation,
            "FunctionVersion",
        ),
        (
            "roll-back-service",
            Aws,
            "lambda-alias",
            Pulumi,
            "functionVersion",
        ),
        (
            "roll-back-service",
            Azure,
            "app-service",
            Terraform,
            "site_config.application_stack",
        ),
        (
            "roll-back-service",
            Azure,
            "app-service",
            Bicep,
            "siteConfig.linuxFxVersion",
        ),
        (
            "roll-back-service",
            Azure,
            "container-app",
            Terraform,
            "template.container.image",
        ),
        (
            "roll-back-service",
            Azure,
            "container-app",
            Bicep,
            "template.containers.image",
        ),
        (
            "roll-back-service",
            Gcp,
            "cloud-run-service",
            Terraform,
            "template.containers.image",
        ),
        (
            "roll-back-service",
            Gcp,
            "cloud-run-service",
            Pulumi,
            "template.containers.image",
        ),
        (
            "roll-back-service",
            Gcp,
            "app-engine-service",
            Terraform,
            "version_id",
        ),
    ];

    for (op, provider, kind, code_kind, expected_attr) in expected {
        let got = code_target_of(op, *provider, kind, *code_kind);
        assert_eq!(
            got.map(|(_, attr)| attr),
            Some(*expected_attr),
            "mismatch for ({op}, {provider:?}, {kind}, {code_kind:?})"
        );
    }

    assert!(code_target_of("restart", Aws, "ecs-service", Terraform).is_none());

    let change = LastingCloudChange {
        provider: Gcp,
        operation: "scale-out".to_string(),
        kind: "cloud-run-service".to_string(),
        resource_id: "svc-1".to_string(),
        resource_name: "web".to_string(),
        value: "5".to_string(),
        sentence: "Scale web to 5".to_string(),
        kind_name: "Cloud Run service".to_string(),
    };
    let target = declared_code_target(&change, Pulumi);
    assert_eq!(
        target.as_ref().map(|t| t.attribute.as_str()),
        Some("template.scaling.minInstanceCount")
    );
}
