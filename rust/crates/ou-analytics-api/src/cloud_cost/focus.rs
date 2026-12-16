//! Cloud costs as a FOCUS 1.2 dataset (`Types/Cloud/CloudCostFocus`).
//!
//! FOCUS, the FinOps Open Cost and Usage Specification, is the column set
//! cost tools read and write. OneUptime writes version 1.2: one row per cost
//! it keeps (a day, an account, a service, a Region and, where the cloud
//! names it, a resource), with the columns 1.2 makes Mandatory and the
//! Conditional ones it has the data for.
//!
//!   - BilledCost is what the cloud billed (the billed basis), EffectiveCost
//!     what it cost with commitments spread over what they cover (the
//!     amortized basis). ListCost and ContractedCost are BilledCost.
//!   - What the cloud took off - the net basis less the amortized one - is
//!     a row of its own, ChargeCategory "Credit".
//!   - ChargeCategory is "Usage", or "Tax" for what AWS bills under Tax.
//!   - Dates are whole UTC days, the ends exclusive; the billing period is
//!     the calendar month.
//!   - BillingAccountId is the account the connection reads the bill from.
//!
//! In the CSV, a null is an empty, unquoted field, every text is quoted, and
//! a text that would start a spreadsheet formula starts with an apostrophe.

use super::csv::starts_a_formula;
use super::days::{add_months, day_start, month_start};
use super::numbers::focus_decimal;
use chrono::{DateTime, Duration, NaiveDate, SecondsFormat, Utc};
use serde_json::{Map, Value};

/// The FOCUS version written (`CLOUD_COST_FOCUS_VERSION`).
pub const CLOUD_COST_FOCUS_VERSION: &str = "1.2";

/// The columns written, in the order FOCUS lists them: alphabetically.
pub const CLOUD_COST_FOCUS_COLUMNS: [&str; 28] = [
    "BilledCost",
    "BillingAccountId",
    "BillingAccountName",
    "BillingCurrency",
    "BillingPeriodEnd",
    "BillingPeriodStart",
    "ChargeCategory",
    "ChargeClass",
    "ChargeDescription",
    "ChargePeriodEnd",
    "ChargePeriodStart",
    "ContractedCost",
    "EffectiveCost",
    "InvoiceIssuerName",
    "ListCost",
    "PricingQuantity",
    "PricingUnit",
    "ProviderName",
    "PublisherName",
    "RegionId",
    "RegionName",
    "ResourceId",
    "ResourceName",
    "ServiceCategory",
    "ServiceName",
    "SubAccountId",
    "SubAccountName",
    "Tags",
];

/// A FOCUS field's value: nothing, a figure or a text.
#[derive(Debug, Clone, PartialEq)]
pub enum FocusValue {
    /// No value: an empty, unquoted field.
    Null,
    /// A figure, as a FOCUS decimal.
    Number(f64),
    /// A text, quoted.
    Text(String),
}

impl FocusValue {
    fn text_or_null(text: &str) -> Self {
        if text.is_empty() {
            Self::Null
        } else {
            Self::Text(text.to_string())
        }
    }
}

/// One FOCUS row, by column.
pub type FocusRow = std::collections::BTreeMap<&'static str, FocusValue>;

/// ProviderName, PublisherName and InvoiceIssuerName: the cloud, as its own
/// FOCUS exports name itself (`getCloudCostFocusProviderName`).
pub fn provider_name(provider: &str) -> String {
    match provider.trim().to_lowercase().as_str() {
        "aws" => "AWS".to_string(),
        "azure" => "Microsoft".to_string(),
        "gcp" => "Google Cloud".to_string(),
        _ if provider.is_empty() => "Unknown".to_string(),
        _ => provider.to_string(),
    }
}

/// The account an AWS role is in: "arn:aws:iam::123456789012:role/x" is
/// "123456789012" (`/^arn:aws[a-z-]*:iam::(\d{12}):/`).
fn aws_role_account(role_arn: &str) -> Option<&str> {
    let rest = role_arn.strip_prefix("arn:aws")?;
    let partition_end = rest.find(':')?;
    let (partition, rest) = rest.split_at(partition_end);
    if !partition
        .chars()
        .all(|c| c.is_ascii_lowercase() || c == '-')
    {
        return None;
    }
    let rest = rest.strip_prefix(":iam::")?;
    let account = rest.get(..12)?;
    (account.chars().all(|c| c.is_ascii_digit()) && rest.get(12..13) == Some(":"))
        .then_some(account)
}

/// The billing account a Google Cloud billing export's table names
/// (`/gcp_billing_export_(?:resource_)?v1_(\w{6})_(\w{6})_(\w{6})$/i`).
fn gcp_export_billing_account(table: &str) -> Option<String> {
    let lower = table.to_ascii_lowercase();
    let id = lower.get(lower.len().checked_sub(20)?..)?;
    let head = lower.get(..lower.len() - 20)?;
    let parts: Vec<&str> = id.split('_').collect();
    let is_id = parts.len() == 3
        && parts
            .iter()
            .all(|part| part.len() == 6 && part.chars().all(|c| c.is_ascii_hexdigit()));
    let is_export = head.ends_with("gcp_billing_export_v1_")
        || head.ends_with("gcp_billing_export_resource_v1_");
    (is_id && is_export).then(|| parts.join("-").to_ascii_uppercase())
}

/// BillingAccountId (`getCloudCostFocusBillingAccountId`): the account the
/// connection reads the bill from - an AWS role's account, a Google Cloud
/// export's billing account - or, without what says it, the account itself.
pub fn billing_account_id(
    provider: &str,
    account_id: &str,
    role_arn: Option<&str>,
    billing_export_table: Option<&str>,
) -> String {
    let provider = provider.trim().to_lowercase();
    if provider == "aws" {
        if let Some(account) = role_arn.and_then(|arn| aws_role_account(arn.trim())) {
            return account.to_string();
        }
    }
    if provider == "gcp" {
        if let Some(account) =
            billing_export_table.and_then(|table| gcp_export_billing_account(table.trim()))
        {
            return account;
        }
    }
    account_id.to_string()
}

/// The services each cloud bills and the FOCUS category that best fits
/// each, by the words their names carry: `(words, after a boundary, before
/// one)`. A service named by none is "Other".
type CategoryWords = &'static [(&'static str, bool, bool)];

const SERVICE_CATEGORIES: &[(&str, CategoryWords)] = &[
    (
        "AI and Machine Learning",
        &[
            ("sagemaker", false, false),
            ("bedrock", false, false),
            ("comprehend", false, false),
            ("rekognition", false, false),
            ("textract", false, false),
            ("polly", false, false),
            ("transcribe", false, false),
            ("translate", false, false),
            ("lex", false, true),
            ("kendra", false, false),
            ("forecast", false, false),
            ("personalize", false, false),
            ("cognitive services", false, false),
            ("azure openai", false, false),
            ("openai", false, false),
            ("machine learning", false, false),
            ("vertex ai", false, false),
            ("ai platform", false, false),
            ("dialogflow", false, false),
            ("vision ai", false, false),
            ("natural language", false, false),
            ("speech-to-text", false, false),
            ("text-to-speech", false, false),
            ("automl", false, false),
            ("gemini", false, false),
            ("document ai", false, false),
            ("ai", true, true),
        ],
    ),
    (
        "Databases",
        &[
            ("rds", true, true),
            ("relational database", false, false),
            ("dynamodb", false, false),
            ("aurora", false, false),
            ("redshift", false, false),
            ("elasticache", false, false),
            ("memorydb", false, false),
            ("documentdb", false, false),
            ("neptune", false, false),
            ("keyspaces", false, false),
            ("timestream", false, false),
            ("qldb", false, false),
            ("sql", true, true),
            ("cosmos", false, false),
            ("database", false, false),
            ("mysql", false, false),
            ("postgres", false, false),
            ("mariadb", false, false),
            ("redis", false, false),
            ("cache for redis", false, false),
            ("bigtable", false, false),
            ("spanner", false, false),
            ("firestore", false, false),
            ("datastore", false, false),
            ("memorystore", false, false),
            ("alloydb", false, false),
            ("cloud sql", false, false),
            ("mongodb", false, false),
        ],
    ),
    (
        "Analytics",
        &[
            ("athena", false, false),
            ("emr", true, true),
            ("elastic mapreduce", false, false),
            ("kinesis", false, false),
            ("glue", false, false),
            ("quicksight", false, false),
            ("opensearch", false, false),
            ("elasticsearch", false, false),
            ("lake formation", false, false),
            ("msk", false, false),
            ("managed streaming for apache kafka", false, false),
            ("data factory", false, false),
            ("synapse", false, false),
            ("databricks", false, false),
            ("hdinsight", false, false),
            ("stream analytics", false, false),
            ("data explorer", false, false),
            ("event hubs", false, false),
            ("bigquery", false, false),
            ("dataflow", false, false),
            ("dataproc", false, false),
            ("pub/sub lite", false, false),
            ("looker", false, false),
            ("composer", false, false),
            ("data fusion", false, false),
            ("analytics", false, false),
        ],
    ),
    (
        "Management and Governance",
        &[
            ("cloudwatch", false, false),
            ("cloudtrail", false, false),
            ("config", true, true),
            ("systems manager", false, false),
            ("cloudformation", false, false),
            ("control tower", false, false),
            ("organizations", false, false),
            ("trusted advisor", false, false),
            ("service catalog", false, false),
            ("x-ray", false, false),
            ("managed grafana", false, false),
            ("managed service for prometheus", false, false),
            ("monitor", false, false),
            ("log analytics", false, false),
            ("application insights", false, false),
            ("automation", false, false),
            ("advisor", false, false),
            ("cost management", false, false),
            ("policy", false, false),
            ("cloud logging", false, false),
            ("cloud monitoring", false, false),
            ("stackdriver", false, false),
            ("operations", false, false),
            ("cloud trace", false, false),
            ("cloud asset", false, false),
            ("resource manager", false, false),
            ("support", true, true),
        ],
    ),
    (
        "Security",
        &[
            ("guardduty", false, false),
            ("inspector", false, false),
            ("macie", false, false),
            ("security hub", false, false),
            ("waf", true, true),
            ("shield", false, false),
            ("firewall", false, false),
            ("key management", false, false),
            ("kms", true, true),
            ("key vault", false, false),
            ("secrets manager", false, false),
            ("secret manager", false, false),
            ("certificate", false, false),
            ("defender", false, false),
            ("sentinel", false, false),
            ("security", false, false),
            ("ddos", false, false),
            ("cloud armor", false, false),
            ("cloudhsm", false, false),
            ("detective", false, false),
        ],
    ),
    (
        "Identity",
        &[
            ("cognito", false, false),
            ("iam", true, true),
            ("identity", false, false),
            ("directory service", false, false),
            ("active directory", false, false),
            ("entra", false, false),
            ("single sign-on", false, false),
            ("sso", true, true),
        ],
    ),
    (
        "Integration",
        &[
            ("sqs", true, true),
            ("simple queue", false, false),
            ("sns", true, true),
            ("simple notification", false, false),
            ("eventbridge", false, false),
            ("step functions", false, false),
            ("mq", true, true),
            ("appsync", false, false),
            ("api gateway", false, false),
            ("api management", false, false),
            ("service bus", false, false),
            ("event grid", false, false),
            ("logic apps", false, false),
            ("pub/sub", false, false),
            ("cloud tasks", false, false),
            ("workflows", false, false),
            ("eventarc", false, false),
            ("apigee", false, false),
            ("cloud scheduler", false, false),
        ],
    ),
    (
        "Networking",
        &[
            ("cloudfront", false, false),
            ("route 53", false, false),
            ("route53", false, false),
            ("vpc", true, true),
            ("virtual private cloud", false, false),
            ("direct connect", false, false),
            ("transit gateway", false, false),
            ("load balanc", false, false),
            ("elb", true, true),
            ("global accelerator", false, false),
            ("data transfer", false, false),
            ("nat gateway", false, false),
            ("privatelink", false, false),
            ("virtual network", false, false),
            ("bandwidth", false, false),
            ("front door", false, false),
            ("cdn", true, true),
            ("application gateway", false, false),
            ("expressroute", false, false),
            ("vpn", false, false),
            ("traffic manager", false, false),
            ("dns", true, true),
            ("network", false, false),
            ("networking", false, false),
            ("interconnect", false, false),
            ("cloud nat", false, false),
            ("cloud router", false, false),
        ],
    ),
    (
        "Storage",
        &[
            ("s3", true, true),
            ("simple storage", false, false),
            ("glacier", false, false),
            ("elastic block store", false, false),
            ("ebs", true, true),
            ("elastic file system", false, false),
            ("efs", true, true),
            ("fsx", false, false),
            ("storage gateway", false, false),
            ("backup", false, false),
            ("storage", false, false),
            ("blob", false, false),
            ("disks", false, false),
            ("files", false, false),
            ("archive", false, false),
            ("filestore", false, false),
            ("persistent disk", false, false),
        ],
    ),
    (
        "Compute",
        &[
            ("ec2", true, true),
            ("elastic compute cloud", false, false),
            ("lambda", false, false),
            ("ecs", true, true),
            ("elastic container", false, false),
            ("eks", true, true),
            ("kubernetes", false, false),
            ("fargate", false, false),
            ("lightsail", false, false),
            ("batch", false, false),
            ("elastic beanstalk", false, false),
            ("app runner", false, false),
            ("outposts", false, false),
            ("virtual machines", false, false),
            ("vm scale sets", false, false),
            ("functions", false, false),
            ("app service", false, false),
            ("container apps", false, false),
            ("container instances", false, false),
            ("aks", false, false),
            ("compute engine", false, false),
            ("cloud run", false, false),
            ("cloud functions", false, false),
            ("app engine", false, false),
            ("gke", true, true),
            ("compute", false, false),
            ("container", false, false),
            ("serverless", false, false),
            ("spot", false, false),
        ],
    ),
    (
        "Developer Tools",
        &[
            ("codebuild", false, false),
            ("codecommit", false, false),
            ("codedeploy", false, false),
            ("codepipeline", false, false),
            ("codeartifact", false, false),
            ("cloud9", false, false),
            ("devops", false, false),
            ("cloud build", false, false),
            ("artifact registry", false, false),
            ("container registry", false, false),
            ("source repositories", false, false),
            ("cloud deploy", false, false),
            ("ecr", true, true),
            ("registry", false, false),
        ],
    ),
    (
        "Internet of Things",
        &[
            ("iot", true, true),
            ("internet of things", false, false),
            ("greengrass", false, false),
            ("digital twins", false, false),
        ],
    ),
    (
        "Media",
        &[
            ("elemental", false, false),
            ("media", false, false),
            ("interactive video", false, false),
            ("ivs", true, true),
            ("transcoder", false, false),
            ("video", false, false),
            ("live stream", false, false),
        ],
    ),
    (
        "Migration",
        &[
            ("migration", false, false),
            ("database migration", false, false),
            ("dms", true, true),
            ("snowball", false, false),
            ("datasync", false, false),
            ("transfer family", false, false),
            ("application discovery", false, false),
            ("azure migrate", false, false),
            ("transfer service", false, false),
        ],
    ),
    (
        "Mobile",
        &[
            ("amplify", false, false),
            ("device farm", false, false),
            ("pinpoint", false, false),
            ("mobile", false, false),
            ("notification hubs", false, false),
            ("firebase", false, false),
        ],
    ),
    (
        "Web",
        &[
            ("static web apps", false, false),
            ("web apps", false, false),
            ("website", false, false),
        ],
    ),
    (
        "Business Applications",
        &[
            ("workspaces", false, false),
            ("workdocs", false, false),
            ("workmail", false, false),
            ("chime", false, false),
            ("connect", false, false),
            ("simple email", false, false),
            ("ses", true, true),
            ("communication services", false, false),
            ("marketplace", false, false),
            ("dynamics", false, false),
            ("power bi", false, false),
            ("maps", false, false),
        ],
    ),
    (
        "Multicloud",
        &[
            ("anthos", false, false),
            ("azure arc", false, false),
            ("outposts", false, false),
            ("multicloud", false, false),
            ("hybrid", false, false),
        ],
    ),
];

/// Whether `byte` is a word character, as a JavaScript `\b` reads one.
const fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Whether `haystack` holds `needle` with the boundaries asked for.
fn holds_words(haystack: &str, needle: &str, left: bool, right: bool) -> bool {
    let bytes = haystack.as_bytes();
    let mut from = 0;
    while let Some(found) = haystack.get(from..).and_then(|rest| rest.find(needle)) {
        let at = from + found;
        let end = at + needle.len();
        let left_ok = !left
            || at == 0
            || !bytes.get(at - 1).copied().is_some_and(is_word_byte)
            || !needle.as_bytes().first().copied().is_some_and(is_word_byte);
        let right_ok = !right
            || end == bytes.len()
            || !bytes.get(end).copied().is_some_and(is_word_byte)
            || !needle.as_bytes().last().copied().is_some_and(is_word_byte);
        if left_ok && right_ok {
            return true;
        }
        from = at + 1;
        while from < haystack.len() && !haystack.is_char_boundary(from) {
            from += 1;
        }
    }
    false
}

/// ServiceCategory (`getCloudCostFocusServiceCategory`).
pub fn service_category(service: &str) -> &'static str {
    let name = service.trim().to_ascii_lowercase();
    if name.is_empty() {
        return "Other";
    }
    SERVICE_CATEGORIES
        .iter()
        .find(|(_, words)| {
            words
                .iter()
                .any(|(needle, left, right)| holds_words(&name, needle, *left, *right))
        })
        .map_or("Other", |(category, _)| category)
}

/// ChargeCategory: "Tax" for what AWS bills under its Tax service, else "Usage".
pub fn charge_category(provider: &str, service: &str) -> &'static str {
    if provider.trim().eq_ignore_ascii_case("aws") && service.trim().eq_ignore_ascii_case("tax") {
        "Tax"
    } else {
        "Usage"
    }
}

const AWS_REGIONS: &[(&str, &str)] = &[
    ("us-east-1", "US East (N. Virginia)"),
    ("us-east-2", "US East (Ohio)"),
    ("us-west-1", "US West (N. California)"),
    ("us-west-2", "US West (Oregon)"),
    ("af-south-1", "Africa (Cape Town)"),
    ("ap-east-1", "Asia Pacific (Hong Kong)"),
    ("ap-south-1", "Asia Pacific (Mumbai)"),
    ("ap-south-2", "Asia Pacific (Hyderabad)"),
    ("ap-southeast-1", "Asia Pacific (Singapore)"),
    ("ap-southeast-2", "Asia Pacific (Sydney)"),
    ("ap-southeast-3", "Asia Pacific (Jakarta)"),
    ("ap-southeast-4", "Asia Pacific (Melbourne)"),
    ("ap-northeast-1", "Asia Pacific (Tokyo)"),
    ("ap-northeast-2", "Asia Pacific (Seoul)"),
    ("ap-northeast-3", "Asia Pacific (Osaka)"),
    ("ca-central-1", "Canada (Central)"),
    ("ca-west-1", "Canada West (Calgary)"),
    ("eu-central-1", "Europe (Frankfurt)"),
    ("eu-central-2", "Europe (Zurich)"),
    ("eu-west-1", "Europe (Ireland)"),
    ("eu-west-2", "Europe (London)"),
    ("eu-west-3", "Europe (Paris)"),
    ("eu-south-1", "Europe (Milan)"),
    ("eu-south-2", "Europe (Spain)"),
    ("eu-north-1", "Europe (Stockholm)"),
    ("il-central-1", "Israel (Tel Aviv)"),
    ("me-south-1", "Middle East (Bahrain)"),
    ("me-central-1", "Middle East (UAE)"),
    ("sa-east-1", "South America (São Paulo)"),
    ("us-gov-east-1", "AWS GovCloud (US-East)"),
    ("us-gov-west-1", "AWS GovCloud (US-West)"),
    ("global", "Global"),
];

const AZURE_REGIONS: &[(&str, &str)] = &[
    ("eastus", "East US"),
    ("eastus2", "East US 2"),
    ("centralus", "Central US"),
    ("northcentralus", "North Central US"),
    ("southcentralus", "South Central US"),
    ("westcentralus", "West Central US"),
    ("westus", "West US"),
    ("westus2", "West US 2"),
    ("westus3", "West US 3"),
    ("canadacentral", "Canada Central"),
    ("canadaeast", "Canada East"),
    ("brazilsouth", "Brazil South"),
    ("northeurope", "North Europe"),
    ("westeurope", "West Europe"),
    ("uksouth", "UK South"),
    ("ukwest", "UK West"),
    ("francecentral", "France Central"),
    ("germanywestcentral", "Germany West Central"),
    ("switzerlandnorth", "Switzerland North"),
    ("norwayeast", "Norway East"),
    ("swedencentral", "Sweden Central"),
    ("polandcentral", "Poland Central"),
    ("italynorth", "Italy North"),
    ("spaincentral", "Spain Central"),
    ("uaenorth", "UAE North"),
    ("qatarcentral", "Qatar Central"),
    ("israelcentral", "Israel Central"),
    ("southafricanorth", "South Africa North"),
    ("centralindia", "Central India"),
    ("southindia", "South India"),
    ("westindia", "West India"),
    ("eastasia", "East Asia"),
    ("southeastasia", "Southeast Asia"),
    ("japaneast", "Japan East"),
    ("japanwest", "Japan West"),
    ("koreacentral", "Korea Central"),
    ("koreasouth", "Korea South"),
    ("australiaeast", "Australia East"),
    ("australiasoutheast", "Australia Southeast"),
    ("australiacentral", "Australia Central"),
    ("global", "Global"),
];

const GCP_REGIONS: &[(&str, &str)] = &[
    ("us-central1", "Iowa"),
    ("us-east1", "South Carolina"),
    ("us-east4", "Northern Virginia"),
    ("us-east5", "Columbus"),
    ("us-south1", "Dallas"),
    ("us-west1", "Oregon"),
    ("us-west2", "Los Angeles"),
    ("us-west3", "Salt Lake City"),
    ("us-west4", "Las Vegas"),
    ("northamerica-northeast1", "Montréal"),
    ("northamerica-northeast2", "Toronto"),
    ("southamerica-east1", "São Paulo"),
    ("southamerica-west1", "Santiago"),
    ("europe-west1", "Belgium"),
    ("europe-west2", "London"),
    ("europe-west3", "Frankfurt"),
    ("europe-west4", "Netherlands"),
    ("europe-west6", "Zurich"),
    ("europe-west8", "Milan"),
    ("europe-west9", "Paris"),
    ("europe-west10", "Berlin"),
    ("europe-west12", "Turin"),
    ("europe-north1", "Finland"),
    ("europe-central2", "Warsaw"),
    ("europe-southwest1", "Madrid"),
    ("me-west1", "Tel Aviv"),
    ("me-central1", "Doha"),
    ("me-central2", "Dammam"),
    ("africa-south1", "Johannesburg"),
    ("asia-east1", "Taiwan"),
    ("asia-east2", "Hong Kong"),
    ("asia-northeast1", "Tokyo"),
    ("asia-northeast2", "Osaka"),
    ("asia-northeast3", "Seoul"),
    ("asia-south1", "Mumbai"),
    ("asia-south2", "Delhi"),
    ("asia-southeast1", "Singapore"),
    ("asia-southeast2", "Jakarta"),
    ("australia-southeast1", "Sydney"),
    ("australia-southeast2", "Melbourne"),
    ("global", "Global"),
];

/// RegionName: the cloud's own name for the Region where OneUptime knows
/// it, else its ID (`getCloudCostFocusRegionName`).
pub fn region_name(provider: &str, region_id: &str) -> String {
    let names: &[(&str, &str)] = match provider.trim().to_lowercase().as_str() {
        "aws" => AWS_REGIONS,
        "azure" => AZURE_REGIONS,
        "gcp" => GCP_REGIONS,
        _ => &[],
    };
    let key = region_id.trim().to_lowercase();
    names
        .iter()
        .find(|(id, _)| *id == key)
        .map_or_else(|| region_id.to_string(), |(_, name)| (*name).to_string())
}

/// ResourceName (`getCloudCostFocusResourceName`): its Name tag, or the
/// last part of an Azure or Google Cloud ID, which their owners name; none
/// where only a generated ID names it.
pub fn resource_name(
    provider: &str,
    resource_id: &str,
    tags: &Map<String, Value>,
) -> Option<String> {
    let resource_id = resource_id.trim();
    if resource_id.is_empty() {
        return None;
    }
    for (key, value) in tags {
        let text = value.as_str().unwrap_or_default();
        if key.to_lowercase() == "name" && !text.trim().is_empty() {
            return Some(text.trim().to_string());
        }
    }
    let provider = provider.trim().to_lowercase();
    if provider == "azure" || provider == "gcp" {
        let trimmed = resource_id.trim_end_matches('/');
        let name = trimmed.rsplit_once('/').map_or(trimmed, |(_, last)| last);
        if !name.is_empty() && name != resource_id {
            return Some(name.to_string());
        }
    }
    None
}

/// One cost as OneUptime keeps it, with what names its accounts.
#[derive(Debug, Clone, Default)]
pub struct FocusSource {
    /// The day, "2026-11-02".
    pub day: String,
    /// aws, azure or gcp.
    pub provider: String,
    /// The AWS account, Azure subscription or Google Cloud project.
    pub account_id: String,
    /// What OneUptime calls it.
    pub account_name: String,
    /// The account it is billed to.
    pub billing_account_id: String,
    /// What the bill calls that account.
    pub billing_account_name: Option<String>,
    /// The service.
    pub service: String,
    /// The Region.
    pub region: String,
    /// The resource.
    pub resource_id: String,
    /// The currency it is billed in.
    pub currency: String,
    /// The billed basis.
    pub cost: f64,
    /// The amortized basis.
    pub amortized_cost: f64,
    /// The net basis.
    pub net_cost: f64,
    /// Its tags, as the cloud wrote them.
    pub tags: Map<String, Value>,
}

/// A moment as FOCUS writes it: "2026-11-02T00:00:00Z".
pub fn focus_date_time(moment: DateTime<Utc>) -> String {
    moment.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// What the cloud took off a cost: its net figure less its amortized one,
/// nothing under a ten-millionth (`getCloudCostFocusCredit`).
pub fn focus_credit(source: &FocusSource) -> f64 {
    let net = if source.net_cost.is_finite() {
        source.net_cost
    } else {
        0.0
    };
    let amortized = if source.amortized_cost.is_finite() {
        source.amortized_cost
    } else {
        0.0
    };
    let credit = net - amortized;
    if credit.abs() < 0.000_000_1 {
        0.0
    } else {
        credit
    }
}

fn finite(figure: f64) -> f64 {
    if figure.is_finite() {
        figure
    } else {
        0.0
    }
}

/// A cost's FOCUS rows (`toCloudCostFocusRows`): its usage (or tax), and -
/// when the cloud took something off it - a Credit row of what it took off.
pub fn focus_rows(source: &FocusSource) -> Vec<FocusRow> {
    let day = NaiveDate::parse_from_str(source.day.get(..10).unwrap_or(&source.day), "%Y-%m-%d")
        .unwrap_or_default();
    let month = month_start(day);
    let provider = provider_name(&source.provider);
    let service = match source.service.trim() {
        "" => "Unknown".to_string(),
        service => service.to_string(),
    };
    let region_id = source.region.trim();
    let resource_id = source.resource_id.trim();
    let category = charge_category(&source.provider, &service);

    let billing_account_id = if source.billing_account_id.is_empty() {
        source.account_id.clone()
    } else {
        source.billing_account_id.clone()
    };
    let billing_account_name = match source
        .billing_account_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        Some(name) => FocusValue::Text(name.to_string()),
        None if source.billing_account_id == source.account_id => {
            FocusValue::text_or_null(source.account_name.trim())
        }
        None => FocusValue::Null,
    };
    let sub_account_name = match source.account_name.trim() {
        "" => source.account_id.clone(),
        name => name.to_string(),
    };

    let mut shared = FocusRow::new();
    shared.insert("BillingAccountId", FocusValue::Text(billing_account_id));
    shared.insert("BillingAccountName", billing_account_name);
    shared.insert(
        "BillingCurrency",
        FocusValue::Text(source.currency.trim().to_uppercase()),
    );
    shared.insert(
        "BillingPeriodEnd",
        FocusValue::Text(focus_date_time(day_start(add_months(month, 1)))),
    );
    shared.insert(
        "BillingPeriodStart",
        FocusValue::Text(focus_date_time(day_start(month))),
    );
    shared.insert("ChargeClass", FocusValue::Null);
    shared.insert(
        "ChargePeriodEnd",
        FocusValue::Text(focus_date_time(day_start(day + Duration::days(1)))),
    );
    shared.insert(
        "ChargePeriodStart",
        FocusValue::Text(focus_date_time(day_start(day))),
    );
    shared.insert("InvoiceIssuerName", FocusValue::Text(provider.clone()));
    shared.insert("PricingQuantity", FocusValue::Null);
    shared.insert("PricingUnit", FocusValue::Null);
    shared.insert("ProviderName", FocusValue::Text(provider.clone()));
    shared.insert("PublisherName", FocusValue::Text(provider));
    shared.insert("RegionId", FocusValue::text_or_null(region_id));
    shared.insert(
        "RegionName",
        if region_id.is_empty() {
            FocusValue::Null
        } else {
            FocusValue::Text(region_name(&source.provider, region_id))
        },
    );
    shared.insert("ResourceId", FocusValue::text_or_null(resource_id));
    shared.insert(
        "ResourceName",
        resource_name(&source.provider, resource_id, &source.tags)
            .map_or(FocusValue::Null, FocusValue::Text),
    );
    shared.insert(
        "ServiceCategory",
        FocusValue::Text(service_category(&service).to_string()),
    );
    shared.insert("ServiceName", FocusValue::Text(service.clone()));
    shared.insert("SubAccountId", FocusValue::Text(source.account_id.clone()));
    shared.insert("SubAccountName", FocusValue::Text(sub_account_name));
    shared.insert(
        "Tags",
        if source.tags.is_empty() {
            FocusValue::Null
        } else {
            FocusValue::Text(Value::Object(source.tags.clone()).to_string())
        },
    );

    let billed = finite(source.cost);
    let mut usage = shared.clone();
    usage.insert("BilledCost", FocusValue::Number(billed));
    usage.insert("ChargeCategory", FocusValue::Text(category.to_string()));
    usage.insert(
        "ChargeDescription",
        FocusValue::Text(if category == "Tax" {
            "Tax".to_string()
        } else {
            format!("{service} usage")
        }),
    );
    usage.insert("ContractedCost", FocusValue::Number(billed));
    usage.insert(
        "EffectiveCost",
        FocusValue::Number(finite(source.amortized_cost)),
    );
    usage.insert("ListCost", FocusValue::Number(billed));
    let mut rows = vec![usage];

    let credit = focus_credit(source);
    if credit != 0.0 {
        let mut row = shared;
        row.insert("BilledCost", FocusValue::Number(credit));
        row.insert("ChargeCategory", FocusValue::Text("Credit".to_string()));
        row.insert(
            "ChargeDescription",
            FocusValue::Text(format!("Credits, refunds and discounts on {service}")),
        );
        row.insert("ContractedCost", FocusValue::Number(credit));
        row.insert("EffectiveCost", FocusValue::Number(credit));
        row.insert("ListCost", FocusValue::Number(credit));
        rows.push(row);
    }
    rows
}

/// A FOCUS field (`toCloudCostFocusField`): nothing for null, a figure as
/// it is, a text quoted.
pub fn focus_field(value: &FocusValue) -> String {
    match value {
        FocusValue::Null => String::new(),
        FocusValue::Number(figure) => focus_decimal(*figure),
        FocusValue::Text(text) => {
            let safe = if starts_a_formula(text) {
                format!("'{text}")
            } else {
                text.clone()
            };
            format!("\"{}\"", safe.replace('"', "\"\""))
        }
    }
}

/// The file's first line: the columns' IDs.
pub fn focus_csv_header() -> String {
    format!("{}\n", CLOUD_COST_FOCUS_COLUMNS.join(","))
}

/// A row as one line of the file, its columns in their order.
pub fn focus_csv_line(row: &FocusRow) -> String {
    let fields: Vec<String> = CLOUD_COST_FOCUS_COLUMNS
        .iter()
        .map(|column| focus_field(row.get(column).unwrap_or(&FocusValue::Null)))
        .collect();
    format!("{}\n", fields.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn source() -> FocusSource {
        FocusSource {
            day: "2026-11-02".to_string(),
            provider: "aws".to_string(),
            account_id: "123456789012".to_string(),
            account_name: "Production".to_string(),
            billing_account_id: "999999999999".to_string(),
            billing_account_name: None,
            service: "Amazon Elastic Compute Cloud - Compute".to_string(),
            region: "us-east-1".to_string(),
            resource_id: "arn:aws:ec2:us-east-1:123456789012:instance/i-0abc".to_string(),
            currency: "usd".to_string(),
            cost: 10.0,
            amortized_cost: 8.0,
            net_cost: 6.5,
            tags: json!({"team": "core", "Name": "web-1"})
                .as_object()
                .cloned()
                .unwrap_or_default(),
        }
    }

    #[test]
    fn a_cost_is_a_usage_row_and_what_was_taken_off_a_credit_row() {
        let rows = focus_rows(&source());
        assert_eq!(rows.len(), 2);
        let usage = focus_csv_line(&rows[0]);
        assert_eq!(
            usage,
            "10,\"999999999999\",,\"USD\",\"2026-12-01T00:00:00Z\",\"2026-11-01T00:00:00Z\",\"Usage\",,\"Amazon Elastic Compute Cloud - Compute usage\",\"2026-11-03T00:00:00Z\",\"2026-11-02T00:00:00Z\",10,8,\"AWS\",10,,,\"AWS\",\"AWS\",\"us-east-1\",\"US East (N. Virginia)\",\"arn:aws:ec2:us-east-1:123456789012:instance/i-0abc\",\"web-1\",\"Compute\",\"Amazon Elastic Compute Cloud - Compute\",\"123456789012\",\"Production\",\"{\"\"Name\"\":\"\"web-1\"\",\"\"team\"\":\"\"core\"\"}\"\n"
        );
        let credit = focus_csv_line(&rows[1]);
        assert!(credit.starts_with("-1.5,"), "{credit}");
        assert!(credit.contains("\"Credit\""), "{credit}");
        assert!(credit.contains(
            "\"Credits, refunds and discounts on Amazon Elastic Compute Cloud - Compute\""
        ));
        assert_eq!(focus_csv_header().split(',').count(), 28);
    }

    #[test]
    fn the_billing_account_is_the_one_the_connection_reads_the_bill_from() {
        assert_eq!(
            billing_account_id(
                "aws",
                "111",
                Some(" arn:aws:iam::123456789012:role/OneUptime"),
                None
            ),
            "123456789012"
        );
        assert_eq!(
            billing_account_id(
                "aws",
                "111",
                Some("arn:aws-us-gov:iam::123456789012:role/x"),
                None
            ),
            "123456789012"
        );
        assert_eq!(
            billing_account_id("aws", "111", Some("arn:aws:iam::12345:role/x"), None),
            "111"
        );
        assert_eq!(
            billing_account_id(
                "gcp",
                "my-project",
                None,
                Some("billing.gcp_billing_export_resource_v1_01ab23_45CD67_89ef01")
            ),
            "01AB23-45CD67-89EF01"
        );
        assert_eq!(
            billing_account_id("azure", "sub-1", Some("x"), Some("y")),
            "sub-1"
        );
    }

    #[test]
    fn a_service_falls_in_the_category_its_words_name() {
        assert_eq!(service_category("Amazon DynamoDB"), "Databases");
        assert_eq!(service_category("Amazon Route 53"), "Networking");
        assert_eq!(service_category("AmazonRoute53"), "Networking");
        assert_eq!(service_category("Amazon Lex"), "AI and Machine Learning");
        assert_eq!(service_category("Alexandria"), "Other");
        assert_eq!(service_category("Cloud Pub/Sub"), "Integration");
        assert_eq!(service_category("Tax"), "Other");
        assert_eq!(service_category(""), "Other");
        assert_eq!(charge_category("aws", " Tax "), "Tax");
        assert_eq!(region_name("gcp", "europe-west3"), "Frankfurt");
        assert_eq!(region_name("azure", "nowhere"), "nowhere");
    }

    #[test]
    fn a_resource_is_named_by_its_name_tag_or_the_last_part_of_its_id() {
        let none = Map::new();
        assert_eq!(
            resource_name(
                "azure",
                "/subscriptions/s/resourceGroups/g/providers/x/vm-1/",
                &none
            ),
            Some("vm-1".to_string())
        );
        assert_eq!(resource_name("aws", "i-0abc", &none), None);
        assert_eq!(resource_name("gcp", "plain", &none), None);
        assert_eq!(resource_name("gcp", "", &none), None);
    }
}
