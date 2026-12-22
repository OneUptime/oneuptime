//! What a cloud resource type is called (Node's `Types/Cloud/CloudResourceCatalog`'s
//! `getCloudResourceTypeDisplayName`, and `CloudPlatform`'s `getCloudProviderLabel`): the
//! catalog's label of the type - "EC2 Instance", "Virtual Machine" - a named only type's
//! ("Subnet"), else the type in words ("Transit Gateway Attachment (EC2)"), so nothing an
//! email names renders blank.
//!
//! [`TYPES`] and [`NAMED_ONLY`] are Node's `CLOUD_RESOURCE_TYPES` and
//! `NAMED_ONLY_RESOURCE_TYPES`, read from the catalog Node kept: provider, type and label.

/// Every resource type the catalog lists: provider, type as its cloud spells it, label.
pub const TYPES: &[(&str, &str, &str)] = &[
    (
        "azure",
        "Microsoft.Compute/virtualMachines",
        "Virtual Machine",
    ),
    (
        "azure",
        "Microsoft.Compute/virtualMachineScaleSets",
        "Virtual Machine Scale Set",
    ),
    ("azure", "Microsoft.Compute/disks", "Managed Disk"),
    ("azure", "Microsoft.Network/loadBalancers", "Load Balancer"),
    (
        "azure",
        "Microsoft.Network/applicationGateways",
        "Application Gateway",
    ),
    (
        "azure",
        "Microsoft.Network/publicIPAddresses",
        "Public IP Address",
    ),
    ("azure", "Microsoft.Network/natGateways", "NAT Gateway"),
    (
        "azure",
        "Microsoft.Network/virtualNetworkGateways",
        "Virtual Network Gateway",
    ),
    (
        "azure",
        "Microsoft.Network/expressRouteCircuits",
        "ExpressRoute Circuit",
    ),
    (
        "azure",
        "Microsoft.Network/azureFirewalls",
        "Azure Firewall",
    ),
    (
        "azure",
        "Microsoft.Network/frontdoors",
        "Front Door (classic)",
    ),
    (
        "azure",
        "Microsoft.Cdn/profiles",
        "Front Door and CDN Profile",
    ),
    (
        "azure",
        "Microsoft.Network/trafficmanagerprofiles",
        "Traffic Manager Profile",
    ),
    (
        "azure",
        "Microsoft.Network/networkInterfaces",
        "Network Interface",
    ),
    (
        "azure",
        "Microsoft.Network/virtualNetworks",
        "Virtual Network",
    ),
    (
        "azure",
        "Microsoft.Network/privateEndpoints",
        "Private Endpoint",
    ),
    ("azure", "Microsoft.Network/dnszones", "DNS Zone"),
    ("azure", "Microsoft.Network/bastionHosts", "Bastion"),
    (
        "azure",
        "Microsoft.Storage/storageAccounts",
        "Storage Account",
    ),
    (
        "azure",
        "Microsoft.RecoveryServices/vaults",
        "Recovery Services Vault",
    ),
    (
        "azure",
        "Microsoft.Web/sites",
        "App Service or Function App",
    ),
    ("azure", "Microsoft.Web/sites/slots", "Deployment Slot"),
    ("azure", "Microsoft.Web/serverfarms", "App Service Plan"),
    ("azure", "Microsoft.Web/staticSites", "Static Web App"),
    ("azure", "Microsoft.App/containerApps", "Container App"),
    (
        "azure",
        "Microsoft.App/managedEnvironments",
        "Container Apps Environment",
    ),
    (
        "azure",
        "Microsoft.ContainerInstance/containerGroups",
        "Container Instance",
    ),
    (
        "azure",
        "Microsoft.ContainerService/managedClusters",
        "AKS Cluster",
    ),
    (
        "azure",
        "Microsoft.ContainerRegistry/registries",
        "Container Registry",
    ),
    (
        "azure",
        "Microsoft.SignalRService/SignalR",
        "SignalR Service",
    ),
    ("azure", "Microsoft.Sql/servers/databases", "SQL Database"),
    (
        "azure",
        "Microsoft.Sql/servers/elasticpools",
        "SQL Elastic Pool",
    ),
    (
        "azure",
        "Microsoft.Sql/managedInstances",
        "SQL Managed Instance",
    ),
    (
        "azure",
        "Microsoft.DBforPostgreSQL/flexibleServers",
        "PostgreSQL Flexible Server",
    ),
    (
        "azure",
        "Microsoft.DBforMySQL/flexibleServers",
        "MySQL Flexible Server",
    ),
    (
        "azure",
        "Microsoft.DocumentDB/databaseAccounts",
        "Cosmos DB Account",
    ),
    ("azure", "Microsoft.Cache/redis", "Azure Cache for Redis"),
    (
        "azure",
        "Microsoft.Cache/redisEnterprise",
        "Azure Managed Redis",
    ),
    (
        "azure",
        "Microsoft.ServiceBus/namespaces",
        "Service Bus Namespace",
    ),
    (
        "azure",
        "Microsoft.EventHub/namespaces",
        "Event Hubs Namespace",
    ),
    ("azure", "Microsoft.EventGrid/topics", "Event Grid Topic"),
    (
        "azure",
        "Microsoft.EventGrid/systemTopics",
        "Event Grid System Topic",
    ),
    (
        "azure",
        "Microsoft.EventGrid/namespaces",
        "Event Grid Namespace",
    ),
    ("azure", "Microsoft.ApiManagement/service", "API Management"),
    ("azure", "Microsoft.Logic/workflows", "Logic App"),
    ("azure", "Microsoft.DataFactory/factories", "Data Factory"),
    ("azure", "Microsoft.Synapse/workspaces", "Synapse Workspace"),
    ("azure", "Microsoft.Kusto/clusters", "Data Explorer Cluster"),
    (
        "azure",
        "Microsoft.StreamAnalytics/streamingjobs",
        "Stream Analytics Job",
    ),
    (
        "azure",
        "Microsoft.CognitiveServices/accounts",
        "Azure AI Services or OpenAI",
    ),
    (
        "azure",
        "Microsoft.Search/searchServices",
        "AI Search Service",
    ),
    (
        "azure",
        "Microsoft.MachineLearningServices/workspaces",
        "Machine Learning Workspace",
    ),
    ("azure", "Microsoft.KeyVault/vaults", "Key Vault"),
    (
        "azure",
        "Microsoft.Insights/components",
        "Application Insights",
    ),
    (
        "azure",
        "Microsoft.OperationalInsights/workspaces",
        "Log Analytics Workspace",
    ),
    (
        "azure",
        "Microsoft.Automation/automationAccounts",
        "Automation Account",
    ),
    ("azure", "Microsoft.Devices/IotHubs", "IoT Hub"),
    ("aws", "AWS::EC2::Instance", "EC2 Instance"),
    (
        "aws",
        "AWS::AutoScaling::AutoScalingGroup",
        "Auto Scaling Group",
    ),
    ("aws", "AWS::EC2::Volume", "EBS Volume"),
    (
        "aws",
        "AWS::ElasticLoadBalancing::LoadBalancer",
        "Classic Load Balancer",
    ),
    (
        "aws",
        "AWS::ElasticLoadBalancingV2::LoadBalancer",
        "Elastic Load Balancer (ALB, NLB, GWLB)",
    ),
    ("aws", "AWS::EC2::NatGateway", "NAT Gateway"),
    ("aws", "AWS::EC2::TransitGateway", "Transit Gateway"),
    (
        "aws",
        "AWS::EC2::VPNConnection",
        "Site-to-Site VPN Connection",
    ),
    (
        "aws",
        "AWS::DirectConnect::Connection",
        "Direct Connect Connection",
    ),
    (
        "aws",
        "AWS::CloudFront::Distribution",
        "CloudFront Distribution",
    ),
    (
        "aws",
        "AWS::GlobalAccelerator::Accelerator",
        "Global Accelerator",
    ),
    ("aws", "AWS::Route53::HealthCheck", "Route 53 Health Check"),
    ("aws", "AWS::NetworkFirewall::Firewall", "Network Firewall"),
    ("aws", "AWS::S3::Bucket", "S3 Bucket"),
    ("aws", "AWS::EFS::FileSystem", "EFS File System"),
    ("aws", "AWS::FSx::FileSystem", "FSx File System"),
    ("aws", "AWS::ECS::Cluster", "ECS Cluster"),
    ("aws", "AWS::ECS::Service", "ECS Service"),
    ("aws", "AWS::AppRunner::Service", "App Runner Service"),
    (
        "aws",
        "AWS::ElasticBeanstalk::Environment",
        "Elastic Beanstalk Environment",
    ),
    ("aws", "AWS::Lambda::Function", "Lambda Function"),
    (
        "aws",
        "AWS::StepFunctions::StateMachine",
        "Step Functions State Machine",
    ),
    ("aws", "AWS::RDS::DBInstance", "RDS DB Instance"),
    ("aws", "AWS::RDS::DBCluster", "Aurora / RDS DB Cluster"),
    ("aws", "AWS::DocDB::DBInstance", "DocumentDB Instance"),
    ("aws", "AWS::DocDB::DBCluster", "DocumentDB Cluster"),
    ("aws", "AWS::Neptune::DBInstance", "Neptune Instance"),
    ("aws", "AWS::Neptune::DBCluster", "Neptune Cluster"),
    ("aws", "AWS::DynamoDB::Table", "DynamoDB Table"),
    (
        "aws",
        "AWS::ElastiCache::CacheCluster",
        "ElastiCache Cluster",
    ),
    (
        "aws",
        "AWS::ElastiCache::ReplicationGroup",
        "ElastiCache Replication Group",
    ),
    (
        "aws",
        "AWS::ElastiCache::ServerlessCache",
        "ElastiCache Serverless Cache",
    ),
    ("aws", "AWS::MemoryDB::Cluster", "MemoryDB Cluster"),
    ("aws", "AWS::Redshift::Cluster", "Redshift Cluster"),
    ("aws", "AWS::OpenSearchService::Domain", "OpenSearch Domain"),
    ("aws", "AWS::Glue::Job", "Glue Job"),
    ("aws", "AWS::Athena::WorkGroup", "Athena Workgroup"),
    ("aws", "AWS::SQS::Queue", "SQS Queue"),
    ("aws", "AWS::SNS::Topic", "SNS Topic"),
    ("aws", "AWS::Kinesis::Stream", "Kinesis Data Stream"),
    (
        "aws",
        "AWS::KinesisFirehose::DeliveryStream",
        "Data Firehose Stream",
    ),
    ("aws", "AWS::AmazonMQ::Broker", "Amazon MQ Broker"),
    ("aws", "AWS::MSK::Cluster", "MSK Cluster"),
    ("aws", "AWS::Events::Rule", "EventBridge Rule"),
    ("aws", "AWS::ApiGateway::RestApi", "API Gateway REST API"),
    (
        "aws",
        "AWS::ApiGatewayV2::Api",
        "API Gateway HTTP or WebSocket API",
    ),
    ("aws", "AWS::AppSync::GraphQLApi", "AppSync GraphQL API"),
    ("aws", "AWS::WAFv2::WebACL", "WAF Web ACL"),
    (
        "aws",
        "AWS::CertificateManager::Certificate",
        "ACM Certificate",
    ),
    ("aws", "AWS::KMS::Key", "KMS Key"),
    ("aws", "AWS::Cognito::UserPool", "Cognito User Pool"),
    ("aws", "AWS::SageMaker::Endpoint", "SageMaker Endpoint"),
    ("aws", "AWS::Logs::LogGroup", "CloudWatch Log Group"),
    ("gcp", "gce_instance", "Compute Engine VM Instance"),
    ("gcp", "instance_group", "Instance Group"),
    ("gcp", "gcs_bucket", "Cloud Storage Bucket"),
    ("gcp", "filestore_instance", "Filestore Instance"),
    ("gcp", "https_lb_rule", "External Application Load Balancer"),
    (
        "gcp",
        "internal_http_lb_rule",
        "Internal Application Load Balancer",
    ),
    ("gcp", "vpn_gateway", "Cloud VPN Gateway"),
    ("gcp", "nat_gateway", "Cloud NAT Gateway"),
    ("gcp", "gce_router", "Cloud Router"),
    ("gcp", "cloudsql_database", "Cloud SQL Instance"),
    ("gcp", "alloydb.googleapis.com/Instance", "AlloyDB Instance"),
    ("gcp", "redis_instance", "Memorystore for Redis Instance"),
    ("gcp", "spanner_instance", "Spanner Instance"),
    ("gcp", "bigtable_table", "Bigtable Instance"),
    ("gcp", "bigquery_dataset", "BigQuery Dataset"),
    ("gcp", "cloud_function", "Cloud Run Function"),
    ("gcp", "cloud_run_revision", "Cloud Run Service"),
    ("gcp", "cloud_run_job", "Cloud Run Job"),
    ("gcp", "gae_app", "App Engine Service"),
    ("gcp", "pubsub_topic", "Pub/Sub Topic"),
    ("gcp", "pubsub_subscription", "Pub/Sub Subscription"),
    ("gcp", "cloud_tasks_queue", "Cloud Tasks Queue"),
    (
        "gcp",
        "cloud_composer_environment",
        "Cloud Composer Environment",
    ),
    ("gcp", "dataproc_cluster", "Dataproc Cluster"),
    (
        "gcp",
        "aiplatform.googleapis.com/Endpoint",
        "Vertex AI Endpoint",
    ),
    ("aws", "AWS::EC2::VPC", "VPC"),
    ("aws", "AWS::EC2::Subnet", "VPC Subnet"),
    ("aws", "AWS::EC2::SecurityGroup", "Security Group"),
    ("aws", "AWS::EC2::EIP", "Elastic IP"),
    ("aws", "AWS::EKS::Cluster", "EKS Cluster"),
    (
        "azure",
        "Microsoft.Network/virtualNetworks/subnets",
        "Virtual Network Subnet",
    ),
    (
        "azure",
        "Microsoft.Network/networkSecurityGroups",
        "Network Security Group",
    ),
    (
        "azure",
        "Microsoft.Network/ApplicationGatewayWebApplicationFirewallPolicies",
        "Application Gateway WAF Policy",
    ),
    (
        "azure",
        "Microsoft.Network/FrontDoorWebApplicationFirewallPolicies",
        "Front Door WAF Policy",
    ),
    ("gcp", "compute.googleapis.com/Network", "VPC Network"),
    ("gcp", "compute.googleapis.com/Subnetwork", "VPC Subnet"),
    (
        "gcp",
        "compute.googleapis.com/Firewall",
        "VPC Firewall Rule",
    ),
    (
        "gcp",
        "compute.googleapis.com/SecurityPolicy",
        "Cloud Armor Security Policy",
    ),
    (
        "gcp",
        "compute.googleapis.com/ForwardingRule",
        "Forwarding Rule",
    ),
    (
        "gcp",
        "compute.googleapis.com/BackendService",
        "Backend Service",
    ),
    ("gcp", "compute.googleapis.com/UrlMap", "URL Map"),
    ("gcp", "container.googleapis.com/Cluster", "GKE Cluster"),
];

/// The types the catalog names without listing them (`NAMED_ONLY_RESOURCE_TYPES`).
pub const NAMED_ONLY: &[(&str, &str, &str)] = &[
    ("aws", "AWS::EC2::NetworkInterface", "Network Interface"),
    ("aws", "AWS::EC2::RouteTable", "Route Table"),
    ("aws", "AWS::EC2::InternetGateway", "Internet Gateway"),
    ("aws", "AWS::EC2::VPCEndpoint", "VPC Endpoint"),
    ("aws", "AWS::EC2::LaunchTemplate", "Launch Template"),
    ("aws", "AWS::EC2::KeyPair", "Key Pair"),
    ("aws", "AWS::IAM::Role", "IAM Role"),
    ("aws", "AWS::IAM::InstanceProfile", "Instance Profile"),
    (
        "aws",
        "AWS::ElasticLoadBalancingV2::TargetGroup",
        "Target Group",
    ),
    ("aws", "AWS::ElasticLoadBalancingV2::Listener", "Listener"),
    ("aws", "AWS::ECS::TaskDefinition", "Task Definition"),
    ("aws", "AWS::RDS::DBSubnetGroup", "DB Subnet Group"),
    ("aws", "AWS::SecretsManager::Secret", "Secret"),
    (
        "azure",
        "Microsoft.Network/applicationSecurityGroups",
        "Application Security Group",
    ),
    ("azure", "Microsoft.Network/routeTables", "Route Table"),
    (
        "azure",
        "Microsoft.Network/privateDnsZones",
        "Private DNS Zone",
    ),
    (
        "azure",
        "Microsoft.ManagedIdentity/userAssignedIdentities",
        "Managed Identity",
    ),
    (
        "azure",
        "Microsoft.Compute/availabilitySets",
        "Availability Set",
    ),
    ("azure", "Microsoft.Compute/snapshots", "Disk Snapshot"),
    ("gcp", "compute.googleapis.com/Address", "IP Address"),
    ("gcp", "compute.googleapis.com/Route", "Route"),
    (
        "gcp",
        "compute.googleapis.com/InstanceGroup",
        "Instance Group",
    ),
    (
        "gcp",
        "compute.googleapis.com/NetworkEndpointGroup",
        "Network Endpoint Group",
    ),
    (
        "gcp",
        "compute.googleapis.com/BackendBucket",
        "Backend Bucket",
    ),
    ("gcp", "compute.googleapis.com/TargetPool", "Target Pool"),
    (
        "gcp",
        "iam.googleapis.com/ServiceAccount",
        "Service Account",
    ),
    ("gcp", "cloudkms.googleapis.com/CryptoKey", "KMS Key"),
];

/// `typeLookupKey`.
fn lookup_key(provider: &str, resource_type: &str) -> (String, String) {
    (
        provider.trim().to_lowercase(),
        resource_type.trim().to_lowercase(),
    )
}

fn find_label(
    list: &[(&str, &str, &'static str)],
    provider: &str,
    resource_type: &str,
) -> Option<&'static str> {
    let wanted = lookup_key(provider, resource_type);
    list.iter()
        .find(|(p, t, _)| lookup_key(p, t) == wanted)
        .map(|(_, _, label)| *label)
}

/// `getCloudProviderLabel`: AWS, Azure, Google Cloud - or the provider as it came.
pub fn provider_label(provider: &str) -> String {
    match provider {
        "aws" => "AWS".to_string(),
        "gcp" => "Google Cloud".to_string(),
        "azure" => "Azure".to_string(),
        other => other.to_string(),
    }
}

/// `getCloudResourceTypeLabel`: the catalog's label of the type, else the type as its cloud spells
/// it - what says which resource holds an address the blocklist protects.
pub fn type_label(provider: &str, resource_type: &str) -> String {
    find_label(TYPES, provider, resource_type)
        .map_or_else(|| resource_type.trim().to_string(), str::to_string)
}

/// `getCloudResourceTypeDisplayName`: the catalog's label, a named only type's, else the type
/// in words.
pub fn type_display_name(provider: &str, resource_type: &str) -> String {
    if !provider.is_empty() && !resource_type.is_empty() {
        if let Some(label) = find_label(TYPES, provider, resource_type)
            .or_else(|| find_label(NAMED_ONLY, provider, resource_type))
        {
            return label.to_string();
        }
    }
    readable_type(resource_type)
}

/// The services a Google Cloud asset type is named after, as people call them.
const GCP_SERVICE_NAMES: [(&str, &str); 21] = [
    ("aiplatform", "Vertex AI"),
    ("alloydb", "AlloyDB"),
    ("artifactregistry", "Artifact Registry"),
    ("bigquery", "BigQuery"),
    ("bigtableadmin", "Bigtable"),
    ("cloudfunctions", "Cloud Functions"),
    ("cloudkms", "Cloud KMS"),
    ("compute", "Compute Engine"),
    ("container", "GKE"),
    ("dns", "Cloud DNS"),
    ("file", "Filestore"),
    ("iam", "IAM"),
    ("logging", "Cloud Logging"),
    ("memcache", "Memorystore"),
    ("pubsub", "Pub/Sub"),
    ("redis", "Memorystore"),
    ("run", "Cloud Run"),
    ("secretmanager", "Secret Manager"),
    ("spanner", "Spanner"),
    ("sqladmin", "Cloud SQL"),
    ("storage", "Cloud Storage"),
];

/// JavaScript's `c !== c.toLowerCase() && c === c.toUpperCase()`.
fn is_upper_case_letter(character: char) -> bool {
    let text = character.to_string();
    character.to_lowercase().to_string() != text && character.to_uppercase().to_string() == text
}

/// JavaScript's `c !== c.toUpperCase() && c === c.toLowerCase()`.
fn is_lower_case_letter(character: char) -> bool {
    let text = character.to_string();
    character.to_uppercase().to_string() != text && character.to_lowercase().to_string() == text
}

/// `splitNameIntoWords`: a run-together name in words, by its capitals - a word starts at a
/// capital after a small letter or a digit, and at the last capital of a run that a small
/// letter follows; `_`, `-` and spaces part words.
fn split_name_into_words(name: &str) -> Vec<String> {
    let characters: Vec<char> = name.chars().collect();
    let mut words = Vec::new();
    let mut word = String::new();
    for (index, character) in characters.iter().copied().enumerate() {
        let previous = index
            .checked_sub(1)
            .and_then(|at| characters.get(at))
            .copied();
        let next = characters.get(index + 1).copied();
        if matches!(character, '_' | '-' | ' ') {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            continue;
        }
        let starts_word = !word.is_empty()
            && is_upper_case_letter(character)
            && (previous.is_some_and(is_lower_case_letter)
                || previous.is_some_and(|c| c.is_ascii_digit())
                || (previous.is_some_and(is_upper_case_letter)
                    && next.is_some_and(is_lower_case_letter)));
        if starts_word {
            words.push(std::mem::take(&mut word));
        }
        word.push(character);
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

/// `toSingular`: "gateways" -> "gateway", "policies" -> "policy", "Addresses" -> "Address";
/// "Redis" stays.
fn to_singular(word: &str) -> String {
    let characters: Vec<char> = word.chars().collect();
    let lower = word.to_lowercase();
    let lower_length = lower.chars().count();
    let without = |count: usize| -> String {
        characters[..characters.len().saturating_sub(count)]
            .iter()
            .collect()
    };
    if lower_length > 3 && lower.ends_with("ies") {
        let tail: String = characters[characters.len().saturating_sub(3)..]
            .iter()
            .collect();
        return format!("{}{}", without(3), if tail == "IES" { "Y" } else { "y" });
    }
    for ending in ["sses", "xes", "ches", "shes", "zes"] {
        if lower_length > ending.len() && lower.ends_with(ending) {
            return without(2);
        }
    }
    if lower_length > 2
        && lower.ends_with('s')
        && !lower.ends_with("ss")
        && !lower.ends_with("is")
        && !lower.ends_with("us")
    {
        return without(1);
    }
    word.to_string()
}

/// `toTitleWords`: each word with its first letter a capital, joined by spaces.
fn to_title_words(words: &[String]) -> String {
    words
        .iter()
        .map(|word| {
            let mut characters = word.chars();
            match characters.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), characters.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `getReadableCloudResourceType`: any cloud resource type in words, for one the catalog does
/// not name - `AWS::EC2::TransitGatewayAttachment` is "Transit Gateway Attachment (EC2)",
/// `compute.googleapis.com/TargetHttpsProxy` "Target Https Proxy (Compute Engine)"; a type of
/// no shape it knows is returned as it came.
pub fn readable_type(resource_type: &str) -> String {
    let trimmed = resource_type.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Some(rest) = trimmed.strip_prefix("AWS::") {
        let parts: Vec<&str> = rest.split("::").collect();
        return match parts.as_slice() {
            [service, resource] if !service.is_empty() && !resource.is_empty() => format!(
                "{} ({})",
                to_title_words(&split_name_into_words(resource)),
                to_title_words(&split_name_into_words(service))
            ),
            _ => trimmed.to_string(),
        };
    }
    if let Some(rest) = trimmed.strip_prefix("Microsoft.") {
        let (namespace, segments) = match rest.split_once('/') {
            Some((namespace, after)) => (namespace, after.split('/').collect::<Vec<_>>()),
            None => (rest, Vec::new()),
        };
        let last = segments.last().copied().unwrap_or_default();
        if namespace.is_empty() || last.is_empty() {
            return trimmed.to_string();
        }
        let mut words = split_name_into_words(last);
        if let Some(final_word) = words.last_mut() {
            *final_word = to_singular(final_word);
        }
        return format!(
            "{} ({})",
            to_title_words(&words),
            to_title_words(&split_name_into_words(namespace))
        );
    }
    const ASSET_MARKER: &str = ".googleapis.com/";
    if let Some(marker) = trimmed.find(ASSET_MARKER).filter(|marker| *marker > 0) {
        let service = &trimmed[..marker];
        let kind = &trimmed[marker + ASSET_MARKER.len()..];
        if kind.is_empty() || kind.contains('/') {
            return trimmed.to_string();
        }
        let service_name = GCP_SERVICE_NAMES
            .iter()
            .find(|(name, _)| *name == service)
            .map_or_else(
                || to_title_words(&split_name_into_words(service)),
                |(_, words)| (*words).to_string(),
            );
        return format!(
            "{} ({service_name})",
            to_title_words(&split_name_into_words(kind))
        );
    }
    if trimmed.contains('_') && !trimmed.contains(' ') {
        let words = split_name_into_words(trimmed);
        return if words.is_empty() {
            trimmed.to_string()
        } else {
            to_title_words(&words)
        };
    }
    trimmed.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_type_is_named_as_the_catalog_names_it_or_in_words() {
        assert_eq!(
            type_display_name("aws", "AWS::EC2::Instance"),
            "EC2 Instance"
        );
        assert_eq!(
            type_display_name("AZURE", "microsoft.compute/VIRTUALMACHINES"),
            "Virtual Machine"
        );
        assert_eq!(
            type_display_name("aws", "AWS::EC2::NetworkInterface"),
            "Network Interface"
        );
        assert_eq!(
            type_display_name("", "AWS::EC2::Instance"),
            "Instance (EC2)"
        );
        assert_eq!(provider_label("aws"), "AWS");
        assert_eq!(provider_label("azure"), "Azure");
        assert_eq!(provider_label("gcp"), "Google Cloud");
        assert_eq!(provider_label("openstack"), "openstack");
        assert_eq!(
            readable_type("custom.googleapis.com/Thing"),
            "Thing (Custom)"
        );
        assert_eq!(
            readable_type("custom.googleapis.com/"),
            "custom.googleapis.com/"
        );
        assert_eq!(
            readable_type("custom.googleapis.com/a/b"),
            "custom.googleapis.com/a/b"
        );
        assert_eq!(readable_type("___"), "___");
        assert_eq!(readable_type("Microsoft.Compute/vms"), "Vm (Compute)");
        assert_eq!(type_display_name("aws", ""), "");
        // What Node's getReadableCloudResourceType answered for each.
        for (resource_type, words) in [
            (
                "AWS::EC2::TransitGatewayAttachment",
                "Transit Gateway Attachment (EC2)",
            ),
            (
                "Microsoft.Network/loadBalancers/inboundNatRules",
                "Inbound Nat Rule (Network)",
            ),
            (
                "compute.googleapis.com/TargetHttpsProxy",
                "Target Https Proxy (Compute Engine)",
            ),
            ("gce_router", "Gce Router"),
            (
                "Microsoft.Network/publicIPAddresses",
                "Public IP Address (Network)",
            ),
            ("weird type", "weird type"),
            ("AWS::X", "AWS::X"),
            ("iam.googleapis.com/ServiceAccount", "Service Account (IAM)"),
            ("run.googleapis.com/Service", "Service (Cloud Run)"),
            ("Microsoft.Web/sites/slots", "Slot (Web)"),
            (
                "AWS::ElasticLoadBalancingV2::LoadBalancer",
                "Load Balancer (Elastic Load Balancing V2)",
            ),
            (
                "Microsoft.Storage/storageAccounts/blobServices/containers",
                "Container (Storage)",
            ),
            ("Microsoft.Cache/Redis", "Redis (Cache)"),
            ("AWS::VPCEndpoint::Thing", "Thing (VPC Endpoint)"),
            ("Microsoft.Sql/servers/databases", "Database (Sql)"),
            ("aws_policies", "Aws Policies"),
            (
                "Microsoft.Network/networkSecurityGroups",
                "Network Security Group (Network)",
            ),
            ("Microsoft.X/IES", "IE (X)"),
            ("Microsoft.Compute/disks", "Disk (Compute)"),
        ] {
            assert_eq!(readable_type(resource_type), words, "{resource_type}");
        }
    }
}
