//! What is saved of a connection to a cloud (Node's `CloudConnectionService.validateSettings`):
//! the settings and the credentials of the way it signs in, checked just as its reads need them.
//! "Test connection" tries what a save would store.

use super::connection_hooks::row_str;
use super::{merge_secrets_json, normalize_cloud_provider};
use crate::cloud_reads::gcp_read::is_project_id;
use crate::cloud_savings::aws::is_role_arn;
use crate::cloud_savings::azure::{is_guid, is_tenant};
use crate::cloud_savings::cloud::{read_setting, split_list};
use crate::network_controller::meraki::substring_utf16;
use ou_db_pg::DbError;
use ou_model_hooks::saved_credentials::CLOUD_CONNECTION;
use ou_notifications::aws_sts::AwsStsClient;
use ou_notifications::email_settings::is_aws_region;
use ou_security_connectors::catalog::{ConnectorField, FieldKind};
use ou_security_connectors::google::ServiceAccount;
use ou_security_connectors::settings::{parse_json_object, validate_fields};
use serde_json::{json, Map, Value};
use std::sync::LazyLock;

type Object = Map<String, Value>;

const AWS_ROLE: &str = "aws-role";
const AWS_ACCESS_KEY: &str = "aws-access-key";
/// What OneUptime works out itself: a client's are ignored.
const WORKED_OUT: [&str; 3] = ["authMethod", "clientEmail", "keyProjectId"];
const MAX_REGIONS: usize = 40;
const MAX_SUBSCRIPTIONS: usize = 100;
const MAX_PROJECTS: usize = 20;
const UNKNOWN_CLOUD: &str =
    "Cloud must be 'aws', 'azure' or 'gcp': the clouds OneUptime can connect to.";

/// Who this server is on AWS.
static SERVER: LazyLock<AwsStsClient> = LazyLock::new(AwsStsClient::default);

/// One setting, as the Dashboard's form has it
/// (`packages/Common/Types/CloudConnection/CloudConnectionCatalog.ts`).
struct Field {
    shape: ConnectorField,
    /// What it is where it is left out.
    default: Option<&'static str>,
    /// The way to sign in that it belongs to, where it is not part of each.
    method: Option<&'static str>,
}

const fn text(key: &'static str, title: &'static str) -> Field {
    Field {
        shape: ConnectorField {
            key,
            title,
            kind: FieldKind::Text,
            required: false,
        },
        default: None,
        method: None,
    }
}

const fn needed(key: &'static str, title: &'static str, kind: FieldKind) -> Field {
    Field {
        shape: ConnectorField {
            key,
            title,
            kind,
            required: true,
        },
        ..text(key, title)
    }
}

/// One of `options`, the `default` where it is left out.
const fn choice(
    key: &'static str,
    title: &'static str,
    options: &'static [&'static str],
    default: &'static str,
) -> Field {
    Field {
        shape: ConnectorField {
            key,
            title,
            kind: FieldKind::Dropdown(options),
            required: false,
        },
        default: Some(default),
        method: None,
    }
}

/// `field`, for connections that sign in with `method` alone.
const fn only(method: &'static str, field: Field) -> Field {
    Field {
        method: Some(method),
        ..field
    }
}

const fn read_interval(default: &'static str) -> Field {
    const MINUTES: &[&str] = &["5", "10", "15", "30", "60"];
    choice(
        "readIntervalInMinutes",
        "Read metrics every",
        MINUTES,
        default,
    )
}

const READ_SCOPE: Field = choice(
    "readScope",
    "What to read",
    &["account", "organization"],
    "account",
);
const SAVINGS_ACTIONS: Field = choice(
    "savingsActions",
    "Savings actions",
    &["off", "clean-up", "resize"],
    "off",
);
const DATA_SECURITY: Field = choice(
    "dataSecurity",
    "Data security",
    &["off", "configuration", "content"],
    "off",
);
const DATA_SECURITY_RESPONSE: Field = choice(
    "dataSecurityResponse",
    "Data security response",
    &["off", "block"],
    "off",
);

struct Cloud {
    provider: &'static str,
    title: &'static str,
    /// The ways to sign in that its form offers.
    methods: &'static [&'static str],
    settings: &'static [Field],
    credentials: &'static [Field],
}

const CLOUDS: [Cloud; 3] = [
    Cloud {
        provider: "aws",
        title: "Amazon Web Services",
        methods: &[AWS_ROLE, AWS_ACCESS_KEY],
        settings: &[
            only(AWS_ROLE, needed("roleArn", "Role ARN", FieldKind::Text)),
            only(
                AWS_ACCESS_KEY,
                needed("accessKeyId", "Access key ID", FieldKind::Text),
            ),
            only(AWS_ROLE, READ_SCOPE),
            text("regions", "Regions"),
            read_interval("10"),
            choice("resourceCosts", "Costs per resource", &["off", "on"], "off"),
            SAVINGS_ACTIONS,
            DATA_SECURITY,
            DATA_SECURITY_RESPONSE,
            choice(
                "wafBlocklist",
                "Block addresses in AWS WAF",
                &["off", "rule", "code"],
                "off",
            ),
            choice(
                "securityCaseChecks",
                "Security case checks",
                &["off", "on"],
                "off",
            ),
        ],
        credentials: &[only(
            AWS_ACCESS_KEY,
            needed("secretAccessKey", "Secret access key", FieldKind::Password),
        )],
    },
    Cloud {
        provider: "azure",
        title: "Microsoft Azure",
        methods: &["azure-client-secret"],
        settings: &[
            needed("tenantId", "Directory (tenant) ID", FieldKind::Text),
            needed("clientId", "Application (client) ID", FieldKind::Text),
            READ_SCOPE,
            text("subscriptionIds", "Subscriptions"),
            choice("cloud", "Cloud", &["public", "usgov"], "public"),
            read_interval("5"),
            SAVINGS_ACTIONS,
            DATA_SECURITY,
            DATA_SECURITY_RESPONSE,
            choice(
                "wafBlocklist",
                "Block addresses in Azure WAF",
                &["off", "rule"],
                "off",
            ),
            text("clientSecretExpiresAt", "Client secret expires"),
        ],
        credentials: &[needed("clientSecret", "Client secret", FieldKind::Password)],
    },
    Cloud {
        provider: "gcp",
        title: "Google Cloud",
        methods: &["gcp-service-account-key"],
        settings: &[
            READ_SCOPE,
            text("projectIds", "Projects"),
            text("billingExportTable", "Billing export table"),
            read_interval("5"),
            SAVINGS_ACTIONS,
            DATA_SECURITY,
            DATA_SECURITY_RESPONSE,
            choice(
                "wafBlocklist",
                "Block addresses in Cloud Armor",
                &["off", "rule"],
                "off",
            ),
        ],
        credentials: &[needed(
            "serviceAccountJson",
            "Service account key (JSON)",
            FieldKind::Json,
        )],
    },
];

fn cloud_of(provider: &str) -> Result<&'static Cloud, DbError> {
    let provider = normalize_cloud_provider(provider);
    let cloud = CLOUDS.iter().find(|cloud| Some(cloud.provider) == provider);
    cloud.ok_or_else(|| DbError::BadData(UNKNOWN_CLOUD.to_string()))
}

/// What is stored of a connection.
pub(crate) struct CloudSettings {
    /// `aws`, `azure` or `gcp`.
    pub(crate) provider: &'static str,
    pub(crate) config: Object,
    pub(crate) secrets: Object,
    /// What it is called where nobody named it: the account or the project, when its settings
    /// say which.
    pub(crate) name: String,
}

/// How a connection signs in: the way its settings name, else the one they are for.
fn sign_in_method(cloud: &Cloud, config: &Object) -> Result<&'static str, String> {
    let mut methods = cloud.methods.iter().copied();
    if let Some(named) = config.get("authMethod") {
        let method = methods.find(|method| named.as_str() == Some(*method));
        return method.ok_or_else(|| {
            let methods = cloud.methods.join(", ");
            format!("Sign-in method must be one of: {methods}.")
        });
    }
    let has_role = !row_str(config, "roleArn").is_empty();
    let method = methods.find(|method| *method != AWS_ROLE || has_role);
    Ok(method.unwrap_or_default())
}

/// The fields of the way `method` to sign in, and the `given` values without those of another
/// way: a form whose way was switched sends both. One that no way has stays, to be refused.
fn of_method(fields: &[Field], method: &str, given: &Object) -> (Vec<ConnectorField>, Object) {
    let is_taken = |field: &&Field| field.method.is_none_or(|of| of == method);
    let mut kept = given.clone();
    kept.retain(|key, _| {
        let known = fields.iter().find(|field| field.shape.key == key);
        !WORKED_OUT.contains(&key.as_str()) && known.is_none_or(|field| is_taken(&field))
    });
    for field in fields.iter().filter(is_taken) {
        let given = kept.get(field.shape.key).filter(|value| !value.is_null());
        let is_empty =
            given.is_none_or(|value| value.as_str().is_some_and(|text| text.trim().is_empty()));
        if let Some(default) = field.default.filter(|_| is_empty) {
            kept.insert(field.shape.key.to_string(), json!(default));
        }
    }
    let taken = fields.iter().filter(is_taken);
    (taken.map(|field| field.shape).collect(), kept)
}

fn check_aws(method: &str, config: &Object) -> Result<String, String> {
    let title = "Amazon Web Services".to_string();
    let name = if method == AWS_ROLE {
        let role = read_setting(config, "roleArn");
        if !is_role_arn(&role) {
            return Err("Role ARN must be an IAM role ARN such as arn:aws:iam::123456789012:role/OneUptimeReadOnly.".to_string());
        }
        if !SERVER.is_role_identity_configured() {
            return Err("This OneUptime has no AWS identity to sign in to a role with. Connect with an access key instead.".to_string());
        }
        let account = role.split(':').nth(4);
        account.map_or(title, |account| format!("AWS {account}"))
    } else {
        let id = read_setting(config, "accessKeyId");
        if !(16..=128).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err("Access key ID must be 16-128 letters or digits, such as the 20-character id that starts with AKIA (long-lived) or ASIA (temporary).".to_string());
        }
        title
    };
    let regions = split_list(&read_setting(config, "regions").to_lowercase());
    if regions.len() > MAX_REGIONS {
        return Err(format!("Regions can list at most {MAX_REGIONS} Regions."));
    }
    match regions.iter().find(|region| !is_aws_region(region)) {
        None => Ok(name),
        Some(region) => Err(format!(
            "\"{}\" is not an AWS Region. Use codes such as us-east-1 or eu-central-1.",
            substring_utf16(region, 40)
        )),
    }
}

fn check_azure(config: &Object) -> Result<String, String> {
    let guid = |label: &str| {
        format!("{label} must be a GUID such as 00000000-0000-0000-0000-000000000000.")
    };
    if !is_tenant(&read_setting(config, "tenantId")) {
        return Err("Directory (tenant) ID must be the tenant GUID or a verified domain such as contoso.onmicrosoft.com.".to_string());
    }
    if !is_guid(&read_setting(config, "clientId")) {
        return Err(guid("Application (client) ID"));
    }
    let subscriptions = split_list(&read_setting(config, "subscriptionIds"));
    if subscriptions.len() > MAX_SUBSCRIPTIONS {
        return Err(format!(
            "Subscriptions can list at most {MAX_SUBSCRIPTIONS} subscriptions."
        ));
    }
    if !subscriptions.iter().all(|id| is_guid(id)) {
        return Err(guid("Each subscription"));
    }
    Ok("Microsoft Azure".to_string())
}

/// Checks the key and the projects, and notes in `config` what the list shows of the key: its
/// service account and its project.
fn check_google_cloud(config: &mut Object, secrets: &Object) -> Result<String, String> {
    let json = read_setting(secrets, "serviceAccountJson");
    ServiceAccount::read(&json).map_err(|error| error.message().to_string())?;
    let key = parse_json_object(Some(&json!(json)), "Service account JSON")?;
    let (account, own) = (row_str(&key, "client_email"), row_str(&key, "project_id"));
    let mut projects = split_list(&read_setting(config, "projectIds"));
    if projects.is_empty() && !own.is_empty() {
        projects.push(own.to_string());
    }
    if projects.is_empty() {
        return Err(
            "The key names no project: list the projects to read under Projects.".to_string(),
        );
    }
    if projects.len() > MAX_PROJECTS {
        return Err(format!(
            "Projects can list at most {MAX_PROJECTS} projects."
        ));
    }
    if !projects.iter().all(|project| is_project_id(project)) {
        return Err("Project ID must be a Google Cloud project id: 6-30 lowercase letters, digits and hyphens, such as my-project-123456.".to_string());
    }
    config.insert("clientEmail".to_string(), json!(account));
    if own.is_empty() {
        return Ok("Google Cloud".to_string());
    }
    config.insert("keyProjectId".to_string(), json!(own));
    Ok(format!("Google Cloud {own}"))
}

fn checked(cloud: &Cloud, config: &Object, secrets: &Object) -> Result<CloudSettings, String> {
    let method = sign_in_method(cloud, config)?;
    let (fields, mut config) = of_method(cloud.settings, method, config);
    validate_fields(cloud.title, &fields, &config, "Settings", true)?;
    let (fields, secrets) = of_method(cloud.credentials, method, secrets);
    validate_fields(cloud.title, &fields, &secrets, "Credentials", true)?;
    let name = match cloud.provider {
        "aws" => check_aws(method, &config)?,
        "azure" => check_azure(&config)?,
        _ => check_google_cloud(&mut config, &secrets)?,
    };
    config.insert("authMethod".to_string(), json!(method));
    Ok(CloudSettings {
        provider: cloud.provider,
        config,
        secrets,
        name,
    })
}

/// A form's settings or credentials: an object, or its text.
fn parsed(given: Option<&Value>, label: &str) -> Result<Object, DbError> {
    parse_json_object(given, label).map_err(DbError::BadData)
}

/// What is stored of a new connection to `provider`, or what is wrong with it.
pub(crate) fn new_connection(
    provider: &str,
    config: Option<&Value>,
    secrets: Option<&Value>,
) -> Result<CloudSettings, DbError> {
    let config = parsed(config, "Settings")?;
    let secrets = parsed(secrets, "Credentials")?;
    checked(cloud_of(provider)?, &config, &secrets).map_err(DbError::BadData)
}

/// What is stored of a saved connection once it is changed: the settings a form sends are all of
/// them, a credential it leaves out or empty stays, and one that is null goes.
pub(crate) fn changed_connection(
    provider: &str,
    (stored_config, stored_secrets): (&Object, &Object),
    (config, secrets): (Option<&Value>, Option<&Value>),
) -> Result<CloudSettings, DbError> {
    let cloud = cloud_of(provider)?;
    let config = match config {
        None => stored_config.clone(),
        config => parsed(config, "Settings")?,
    };
    let known: Vec<&str> = cloud
        .credentials
        .iter()
        .map(|field| field.shape.key)
        .collect();
    let given = parsed(secrets, "Credentials")?;
    let secrets = merge_secrets_json(stored_secrets, &given, Some(&known), cloud.title)?;
    let changed = checked(cloud, &config, &secrets).map_err(DbError::BadData)?;
    let title_of = |key: &str| {
        let field = cloud
            .credentials
            .iter()
            .find(|field| field.shape.key == key);
        field.map(|field| field.shape.title)
    };
    CLOUD_CONNECTION
        .check_documents(
            (stored_config, &changed.config),
            (&changed.secrets, &given),
            title_of,
        )
        .map_err(DbError::BadData)?;
    Ok(changed)
}

#[cfg(test)]
pub(crate) mod tests;
