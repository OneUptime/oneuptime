use std::collections::BTreeMap;

use ou_resource_policy::cloud_catalog::{CloudParamValue, CloudProvider, ParsedCloudResource};

use super::*;

#[test]
fn describe_cloud_change_covers_all_providers_kinds_and_operations() {
    let cases: &[(&str, &str, &str)] = &[
        // AWS
        (
            "AwsAccount",
            "cloud restart-service arn:aws:ecs:us-east-1:123456789012:service/prod/checkout",
            "Restart the ECS service checkout",
        ),
        (
            "AwsAccount",
            "cloud start-instance arn:aws:ec2:us-east-1:123456789012:instance/i-0abcdef1234567890",
            "Start the EC2 instance i-0abcdef1234567890",
        ),
        (
            "AwsAccount",
            "cloud reboot-instance arn:aws:ec2:us-east-1:123456789012:instance/i-0abcdef1234567890",
            "Reboot the EC2 instance i-0abcdef1234567890",
        ),
        (
            "AwsAccount",
            "cloud stop-instance arn:aws:ec2:us-east-1:123456789012:instance/i-0abcdef1234567890",
            "Stop the EC2 instance i-0abcdef1234567890",
        ),
        (
            "AwsAccount",
            "cloud fail-over-database arn:aws:rds:us-east-1:123456789012:db:orders-pg",
            "Fail the RDS instance orders-pg over to its standby",
        ),
        (
            "AwsAccount",
            "cloud fail-over-database arn:aws:rds:us-east-1:123456789012:cluster:aurora-main",
            "Fail the Aurora cluster aurora-main over to its standby",
        ),
        (
            "AwsAccount",
            "cloud scale-out arn:aws:autoscaling:us-east-1:123456789012:autoScalingGroup:aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa:autoScalingGroupName/web-asg --count 4",
            "Scale the Auto Scaling group web-asg out to 4 instances",
        ),
        (
            "AwsAccount",
            "cloud set-concurrency arn:aws:lambda:us-east-1:123456789012:function:pay-worker --value 10",
            "Let at most 10 copies of the Lambda function pay-worker run at once",
        ),
        (
            "AwsAccount",
            "cloud set-concurrency arn:aws:lambda:us-east-1:123456789012:function:pay-worker --value 1",
            "Let at most 1 copy of the Lambda function pay-worker run at once",
        ),
        (
            "AwsAccount",
            "cloud set-concurrency arn:aws:lambda:us-east-1:123456789012:function:pay-worker --value none",
            "Remove the limit on how many copies of the Lambda function pay-worker run at once",
        ),
        (
            "AwsAccount",
            "cloud roll-back-service arn:aws:lambda:us-east-1:123456789012:function:pay-worker:prod --to 7",
            "Roll the Lambda alias pay-worker:prod back to 7",
        ),
        (
            "AwsAccount",
            "cloud redrive-queue arn:aws:sqs:us-east-1:123456789012:orders-dlq",
            "Move the messages of the SQS queue orders-dlq back to the queue they came from",
        ),
        (
            "AwsAccount",
            "cloud restart-service arn:aws:apprunner:us-east-1:123456789012:service/shop-api/0123456789abcdef0123456789abcdef",
            "Restart the App Runner service shop-api",
        ),
        (
            "AwsAccount",
            "cloud restart-service arn:aws:elasticbeanstalk:us-east-1:123456789012:environment/shop/shop-prod",
            "Restart the Elastic Beanstalk environment shop-prod",
        ),
        // Azure
        (
            "AzureSubscription",
            "cloud restart-service /subscriptions/11111111-1111-1111-1111-111111111111/resourceGroups/prod/providers/Microsoft.Web/sites/shop-web",
            "Restart the App Service or Function App shop-web",
        ),
        (
            "AzureSubscription",
            "cloud roll-back-service /subscriptions/11111111-1111-1111-1111-111111111111/resourceGroups/prod/providers/Microsoft.Web/sites/shop-web --slot staging",
            "Swap the App Service or Function App shop-web with its staging slot, back to the version before",
        ),
        (
            "AzureSubscription",
            "cloud scale-out /subscriptions/11111111-1111-1111-1111-111111111111/resourceGroups/prod/providers/Microsoft.Web/serverfarms/plan-1 --count 3",
            "Scale the App Service plan plan-1 out to 3 instances",
        ),
        (
            "AzureSubscription",
            "cloud restart-service /subscriptions/11111111-1111-1111-1111-111111111111/resourceGroups/prod/providers/Microsoft.App/containerApps/billing",
            "Restart the Container App billing",
        ),
        (
            "AzureSubscription",
            "cloud restart-service /subscriptions/11111111-1111-1111-1111-111111111111/resourceGroups/prod/providers/Microsoft.ContainerInstance/containerGroups/worker",
            "Restart the container group worker",
        ),
        (
            "AzureSubscription",
            "cloud reboot-instance /subscriptions/11111111-1111-1111-1111-111111111111/resourceGroups/prod/providers/Microsoft.Compute/virtualMachines/vm-1",
            "Reboot the Azure virtual machine vm-1",
        ),
        (
            "AzureSubscription",
            "cloud scale-in /subscriptions/11111111-1111-1111-1111-111111111111/resourceGroups/prod/providers/Microsoft.Compute/virtualMachineScaleSets/vmss-1 --count 2",
            "Scale the VM scale set vmss-1 in to 2 instances",
        ),
        (
            "AzureSubscription",
            "cloud reboot-instance /subscriptions/11111111-1111-1111-1111-111111111111/resourceGroups/prod/providers/Microsoft.DBforPostgreSQL/flexibleServers/pg-1",
            "Reboot the PostgreSQL flexible server pg-1",
        ),
        (
            "AzureSubscription",
            "cloud reboot-instance /subscriptions/11111111-1111-1111-1111-111111111111/resourceGroups/prod/providers/Microsoft.DBforMySQL/flexibleServers/my-1",
            "Reboot the MySQL flexible server my-1",
        ),
        (
            "AzureSubscription",
            "cloud fail-over-database /subscriptions/11111111-1111-1111-1111-111111111111/resourceGroups/prod/providers/Microsoft.Sql/servers/srv-1/failoverGroups/fg-1",
            "Fail the SQL failover group fg-1 over to its standby",
        ),
        // GCP
        (
            "GoogleCloudProject",
            "cloud reboot-instance //compute.googleapis.com/projects/acme-prod/zones/us-central1-a/instances/web-1",
            "Reboot the Compute Engine VM web-1",
        ),
        (
            "GoogleCloudProject",
            "cloud scale-out //run.googleapis.com/projects/acme-prod/locations/us-central1/services/checkout --count 5",
            "Raise the minimum of the Cloud Run service checkout to 5 instances",
        ),
        (
            "GoogleCloudProject",
            "cloud scale-in //run.googleapis.com/projects/acme-prod/locations/us-central1/services/checkout --count 1",
            "Lower the minimum of the Cloud Run service checkout to 1 instance",
        ),
        (
            "GoogleCloudProject",
            "cloud roll-back-service //run.googleapis.com/projects/acme-prod/locations/us-central1/services/checkout",
            "Roll the Cloud Run service checkout back to the version before",
        ),
        (
            "GoogleCloudProject",
            "cloud scale-out //compute.googleapis.com/projects/acme-prod/zones/us-central1-a/instanceGroupManagers/mig-1 --count 6",
            "Scale the managed instance group mig-1 out to 6 instances",
        ),
        (
            "GoogleCloudProject",
            "cloud fail-over-database //cloudsql.googleapis.com/projects/acme-prod/instances/sql-main",
            "Fail the Cloud SQL instance sql-main over to its standby",
        ),
        (
            "GoogleCloudProject",
            "cloud scale-out //appengine.googleapis.com/apps/acme-prod/services/default --count 2",
            "Scale the App Engine service default out to 2 instances",
        ),
    ];

    for (rtype, cmd, expected) in cases {
        let got = describe_cloud_change(rtype, cmd).map(|w| w.sentence);
        assert_eq!(got.as_deref(), Some(*expected), "cmd={cmd}");
    }

    // Cover kind_words & scale_unit edge cases and cloud_resource_short_name fallback
    assert_eq!(
        kind_words(CloudProvider::Aws, "elb-target-group"),
        Some("target group")
    );
    assert_eq!(
        kind_words(CloudProvider::Aws, "elb-load-balancer"),
        Some("load balancer")
    );
    assert_eq!(kind_words(CloudProvider::Aws, "unknown-kind"), None);
    assert_eq!(scale_unit(CloudProvider::Aws, "ec2-instance"), None);

    let fallback_res = ParsedCloudResource {
        provider: CloudProvider::Aws,
        id: "arn:aws:custom:us-east-1:123:thing/my-tail".to_string(),
        account_id: "123".to_string(),
        region: Some("us-east-1".to_string()),
        zone: None,
        kind: None,
        parts: BTreeMap::new(),
    };
    assert_eq!(cloud_resource_short_name(&fallback_res), "my-tail");

    let mut fn_parts = BTreeMap::new();
    fn_parts.insert("functionName", "myfn".to_string());
    let fn_res = ParsedCloudResource {
        provider: CloudProvider::Aws,
        id: "arn:aws:lambda:us-east-1:123:function:myfn".to_string(),
        account_id: "123".to_string(),
        region: Some("us-east-1".to_string()),
        zone: None,
        kind: Some("lambda-function"),
        parts: fn_parts,
    };
    assert_eq!(cloud_resource_short_name(&fn_res), "myfn");
    assert_eq!(count_of(Some(&CloudParamValue::Number(2))), Some(2));
}
