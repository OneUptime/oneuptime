//! Azure Data Security response actions (Node's `AzureDataSecurityResponse.ts`):
//!
//! - `block_azure_storage_public_access` (`allowBlobPublicAccess: false`)
//! - `require_azure_secure_transfer` (`supportsHttpsTrafficOnly: true`, `minimumTlsVersion: "TLS1_2"`)
//! - `turn_on_azure_blob_soft_delete` (14-day blob & container soft delete on `blobServices/default`)

use super::ResponseOutcome;
use ou_db_pg::DbError;
use ou_domain_core::cloud_savings::azure::{
    explain_expired_secret, is_guid, is_resource_id, is_tenant, send_azure_json, sign_in,
};
use ou_domain_core::cloud_savings::cloud::{
    split_list, CloudError, ConnectionSettings, FailureKind,
};
use ou_domain_core::cloud_savings::clouds::Clouds;
use reqwest::Method;
use serde_json::{json, Map, Value};

const STORAGE_API_VERSION: &str = "2023-05-01";
const READ_PERMISSION: &str = "Microsoft.Storage/storageAccounts/read";
const WRITE_PERMISSION: &str = "Microsoft.Storage/storageAccounts/write";
const BLOB_SERVICE_READ_PERMISSION: &str = "Microsoft.Storage/storageAccounts/blobServices/read";
const BLOB_SERVICE_WRITE_PERMISSION: &str = "Microsoft.Storage/storageAccounts/blobServices/write";

/// Retention window (days) configured when enabling Azure Blob & Container soft delete.
pub const AZURE_SOFT_DELETE_DAYS: u64 = 14;

const SECURE_TLS_VERSIONS: [&str; 2] = ["TLS1_2", "TLS1_3"];

struct StorageAccountRef {
    resource_id: String,
    subscription_id: String,
    name: String,
}

fn parse_storage_account_id(resource_id: &str) -> Result<StorageAccountRef, DbError> {
    let id = resource_id.trim();
    let bad = || {
        DbError::BadData(
            "The resource is not a storage account: its id must look like /subscriptions/{id}/resourceGroups/{group}/providers/Microsoft.Storage/storageAccounts/{name}."
                .to_string(),
        )
    };
    if !is_resource_id(id) {
        return Err(bad());
    }
    let parts: Vec<&str> = id.split('/').collect();
    if parts.len() != 9
        || !parts[1].eq_ignore_ascii_case("subscriptions")
        || !is_guid(parts[2])
        || !parts[3].eq_ignore_ascii_case("resourceGroups")
        || parts[4].is_empty()
        || parts[4].len() > 90
        || !parts[5].eq_ignore_ascii_case("providers")
        || !parts[6].eq_ignore_ascii_case("Microsoft.Storage")
        || !parts[7].eq_ignore_ascii_case("storageAccounts")
    {
        return Err(bad());
    }
    let name = parts[8];
    if !(3..=24).contains(&name.len())
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_uppercase() || b.is_ascii_digit())
    {
        return Err(bad());
    }
    Ok(StorageAccountRef {
        resource_id: id.to_string(),
        subscription_id: parts[2].to_string(),
        name: name.to_string(),
    })
}

fn explain_failure(
    error: CloudError,
    account: &StorageAccountRef,
    writing: bool,
    permission: &str,
) -> DbError {
    if error.kind == FailureKind::Authentication {
        return DbError::BadData(explain_expired_secret(error).message);
    }
    if error.kind == FailureKind::Permission {
        let verb = if writing { "change" } else { "read" };
        return DbError::BadData(format!(
            "The app may not {verb} storage account {}: it needs {permission}. Turn on the connection's \"Data security response\" setting and run its updated setup command.",
            account.name
        ));
    }
    if error.status == Some(404) {
        return DbError::BadData(format!(
            "Storage account {} was not found: it may have been deleted or moved.",
            account.name
        ));
    }
    if error.status == Some(409) {
        return DbError::BadData(format!(
            "Azure would not change storage account {} now - a lock on it, or an operation in progress: {}",
            account.name, error.message
        ));
    }
    DbError::BadData(error.message)
}

struct OpenStorageAccount {
    account: StorageAccountRef,
    management: String,
    token: String,
    secret: String,
}

impl OpenStorageAccount {
    fn url_of(&self, suffix: &str) -> String {
        format!(
            "{}{}{suffix}?api-version={STORAGE_API_VERSION}",
            self.management, self.account.resource_id
        )
    }
}

async fn open_storage_account(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    resource_id: &str,
) -> Result<OpenStorageAccount, DbError> {
    if !is_tenant(&settings.config_text("tenantId")) {
        return Err(DbError::BadData(
            "Directory (tenant) ID must be a GUID or a verified domain such as contoso.onmicrosoft.com."
                .to_string(),
        ));
    }
    if !is_guid(&settings.config_text("clientId")) {
        return Err(DbError::BadData(
            "Application (client) ID must be a GUID.".to_string(),
        ));
    }
    let secret = settings.secret_text("clientSecret");
    if secret.is_empty() {
        return Err(DbError::BadData("Client secret is required.".to_string()));
    }
    let cloud = {
        let raw = settings.config_text("cloud").to_lowercase();
        if raw.is_empty() {
            "public".to_string()
        } else {
            raw
        }
    };
    if cloud != "public" && cloud != "usgov" {
        return Err(DbError::BadData(format!(
            "Cloud must be \"public\" or \"usgov\"; received \"{cloud}\"."
        )));
    }
    let account = parse_storage_account_id(resource_id)?;
    let named = split_list(&settings.config_text("subscriptionIds"));
    if !named.is_empty()
        && !named
            .iter()
            .any(|id| id.eq_ignore_ascii_case(&account.subscription_id))
    {
        return Err(DbError::BadData(format!(
            "Storage account {} is in subscription {}, which this connection does not read.",
            account.name, account.subscription_id
        )));
    }
    let us_government = cloud == "usgov";
    let token = sign_in(clouds, settings, us_government)
        .await
        .map_err(|e| DbError::BadData(e.message))?;
    Ok(OpenStorageAccount {
        account,
        management: clouds.endpoints.azure_management(us_government),
        token,
        secret,
    })
}

async fn read_storage_account(
    clouds: &Clouds,
    open: &OpenStorageAccount,
) -> Result<Map<String, Value>, DbError> {
    let url = open.url_of("");
    let answer = send_azure_json(
        clouds,
        &open.token,
        &open.secret,
        Method::GET,
        &url,
        None,
        "storage account request",
        true,
    )
    .await
    .map_err(|err| explain_failure(err, &open.account, false, READ_PERMISSION))?;
    Ok(answer
        .get("properties")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default())
}

async fn patch_storage_account(
    clouds: &Clouds,
    open: &OpenStorageAccount,
    properties: Map<String, Value>,
) -> Result<(), DbError> {
    let url = open.url_of("");
    send_azure_json(
        clouds,
        &open.token,
        &open.secret,
        Method::PATCH,
        &url,
        Some(&json!({ "properties": properties })),
        "storage account update",
        true,
    )
    .await
    .map(|_| ())
    .map_err(|err| explain_failure(err, &open.account, true, WRITE_PERMISSION))
}

fn is_on(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Bool(true)))
        || matches!(value, Some(Value::String(s)) if s == "true" || s == "True")
}

fn is_retention_on(policy: Option<&Value>) -> bool {
    is_on(
        policy
            .and_then(Value::as_object)
            .and_then(|o| o.get("enabled")),
    )
}

/// Turns off anonymous blob access on an Azure Storage Account (`blockAzureStoragePublicAccess`).
pub async fn block_azure_storage_public_access(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    resource_id: &str,
) -> Result<ResponseOutcome, DbError> {
    let open = open_storage_account(clouds, settings, resource_id).await?;
    let props = read_storage_account(clouds, &open).await?;
    if props.get("allowBlobPublicAccess") == Some(&Value::Bool(false)) {
        return Ok(ResponseOutcome {
            changed: false,
            summary: format!(
                "Anonymous blob access is already off on storage account {}; nothing changed.",
                open.account.name
            ),
        });
    }
    let mut patch = Map::new();
    patch.insert("allowBlobPublicAccess".to_string(), json!(false));
    patch_storage_account(clouds, &open, patch).await?;
    Ok(ResponseOutcome {
        changed: true,
        summary: format!(
            "Turned off anonymous blob access on storage account {}: no container in it can be read anonymously now.",
            open.account.name
        ),
    })
}

/// Requires HTTPS and TLS >= 1.2 on an Azure Storage Account (`requireAzureSecureTransfer`).
pub async fn require_azure_secure_transfer(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    resource_id: &str,
) -> Result<ResponseOutcome, DbError> {
    let open = open_storage_account(clouds, settings, resource_id).await?;
    let props = read_storage_account(clouds, &open).await?;
    let mut change = Map::new();
    let mut changed: Vec<String> = Vec::new();

    if !is_on(props.get("supportsHttpsTrafficOnly")) {
        change.insert("supportsHttpsTrafficOnly".to_string(), json!(true));
        changed.push("turned on Secure transfer required".to_string());
    }

    let minimum_tls = props
        .get("minimumTlsVersion")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !SECURE_TLS_VERSIONS.contains(&minimum_tls) {
        change.insert("minimumTlsVersion".to_string(), json!("TLS1_2"));
        let was = if minimum_tls.is_empty() {
            String::new()
        } else {
            format!(" (it was {})", minimum_tls.replace('_', "."))
        };
        changed.push(format!("set the minimum TLS version to 1.2{was}"));
    }

    if changed.is_empty() {
        return Ok(ResponseOutcome {
            changed: false,
            summary: format!(
                "Storage account {} already takes HTTPS only, with TLS 1.2 or later; nothing changed.",
                open.account.name
            ),
        });
    }

    patch_storage_account(clouds, &open, change).await?;
    Ok(ResponseOutcome {
        changed: true,
        summary: format!(
            "On storage account {}, {}: it takes HTTPS only, with TLS 1.2 or later, now.",
            open.account.name,
            changed.join(" and ")
        ),
    })
}

/// Turns on 14-day blob & container soft delete on an Azure Storage Account
/// (`turnOnAzureBlobSoftDelete`).
pub async fn turn_on_azure_blob_soft_delete(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    resource_id: &str,
) -> Result<ResponseOutcome, DbError> {
    let open = open_storage_account(clouds, settings, resource_id).await?;
    let url = open.url_of("/blobServices/default");
    let current = send_azure_json(
        clouds,
        &open.token,
        &open.secret,
        Method::GET,
        &url,
        None,
        "blob service request",
        true,
    )
    .await
    .map_err(|err| explain_failure(err, &open.account, false, BLOB_SERVICE_READ_PERMISSION))?;

    let mut properties = current
        .get("properties")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let blobs = is_retention_on(properties.get("deleteRetentionPolicy"));
    let containers = is_retention_on(properties.get("containerDeleteRetentionPolicy"));

    if blobs && containers {
        return Ok(ResponseOutcome {
            changed: false,
            summary: format!(
                "Soft delete was already on for the blobs and containers of storage account {}; nothing changed.",
                open.account.name
            ),
        });
    }

    let policy = json!({ "enabled": true, "days": AZURE_SOFT_DELETE_DAYS });
    if !blobs {
        properties.insert("deleteRetentionPolicy".to_string(), policy.clone());
    }
    if !containers {
        properties.insert("containerDeleteRetentionPolicy".to_string(), policy);
    }

    send_azure_json(
        clouds,
        &open.token,
        &open.secret,
        Method::PUT,
        &url,
        Some(&json!({ "properties": properties })),
        "blob service update",
        true,
    )
    .await
    .map_err(|err| explain_failure(err, &open.account, true, BLOB_SERVICE_WRITE_PERMISSION))?;

    let what = match (blobs, containers) {
        (false, false) => "blobs and containers",
        (false, true) => "blobs",
        _ => "containers",
    };
    Ok(ResponseOutcome {
        changed: true,
        summary: format!(
            "Turned on soft delete for the {what} of storage account {}: a deleted one can be restored for {AZURE_SOFT_DELETE_DAYS} days.",
            open.account.name
        ),
    })
}
