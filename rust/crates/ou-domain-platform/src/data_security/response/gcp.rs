//! Google Cloud Data Security response actions (Node's `GcpDataSecurityResponse.ts`):
//!
//! - `block_gcs_bucket_public_access` (`iamConfiguration.publicAccessPrevention = "enforced"`)
//! - `turn_on_gcs_bucket_versioning` (`versioning.enabled = true`)
//! - `turn_on_gcs_uniform_access` (`iamConfiguration.uniformBucketLevelAccess.enabled = true`)

use super::ResponseOutcome;
use ou_db_pg::DbError;
use ou_domain_core::cloud_savings::cloud::{
    split_list, CloudError, ConnectionSettings, FailureKind, URI_COMPONENT,
};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::cloud_savings::gcp::{read_key, send_gcp_json, sign_in_with_scope};
use percent_encoding::utf8_percent_encode;
use reqwest::Method;
use serde_json::{json, Value};

const STORAGE_SERVICE: &str = "storage.googleapis.com";
/// Narrowest GCS scope that permits `buckets.patch`.
pub const GCS_BUCKET_ADMIN_SCOPE: &str = "https://www.googleapis.com/auth/devstorage.full_control";
const BUCKET_FIELDS: &str = "name,iamConfiguration";
const VERSIONING_FIELDS: &str = "name,versioning";
const READ_PERMISSION: &str = "storage.buckets.get";
const WRITE_PERMISSION: &str = "storage.buckets.update";

/// Validates a GCS bucket name (3..=222 lowercase letters, digits, `.`, `_`, `-`; starts/ends
/// with lowercase letter or digit).
pub fn assert_gcs_bucket_name(bucket: &str) -> Result<String, DbError> {
    let name = bucket.trim();
    let bytes = name.as_bytes();
    let valid = (3..=222).contains(&bytes.len())
        && bytes
            .first()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes
            .last()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes.iter().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        });
    if !valid {
        return Err(DbError::BadData(
            "A bucket's name is 3 to 222 lowercase letters, digits, dots, hyphens and underscores."
                .to_string(),
        ));
    }
    Ok(name.to_string())
}

fn explain_failure(error: CloudError, bucket: &str, writing: bool) -> DbError {
    if error.kind == FailureKind::Permission {
        let verb = if writing { "change" } else { "read" };
        let perm = if writing {
            WRITE_PERMISSION
        } else {
            READ_PERMISSION
        };
        return DbError::BadData(format!(
            "The service account may not {verb} bucket {bucket}: it needs {perm}. Turn on the connection's \"Data security response\" setting and run its updated setup command."
        ));
    }
    if error.status == Some(404) {
        return DbError::BadData(format!(
            "Bucket {bucket} was not found: it may have been deleted."
        ));
    }
    DbError::BadData(error.message)
}

struct OpenBucket {
    bucket: String,
    token: String,
}

async fn open_bucket(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    bucket: &str,
) -> Result<OpenBucket, DbError> {
    let key = read_key(settings).map_err(|e| DbError::BadData(e.message))?;
    let named = split_list(&settings.config_text("projectIds"));
    let organization = settings.config_text("readScope") == "organization";
    if named.is_empty() && key.project_id.is_empty() && !organization {
        return Err(DbError::BadData(
            "The key names no project: list the projects to read under Projects.".to_string(),
        ));
    }
    let bucket = assert_gcs_bucket_name(bucket)?;
    let token = sign_in_with_scope(clouds, settings, &key, GCS_BUCKET_ADMIN_SCOPE)
        .await
        .map_err(|e| DbError::BadData(e.message))?;
    Ok(OpenBucket { bucket, token })
}

async fn bucket_request(
    clouds: &Clouds,
    open: &OpenBucket,
    method: Method,
    fields: &str,
    body: Option<&Value>,
    step: &str,
) -> Result<Value, DbError> {
    let encoded_bucket = utf8_percent_encode(&open.bucket, URI_COMPONENT);
    let encoded_fields = utf8_percent_encode(fields, URI_COMPONENT);
    let url = format!(
        "{}/b/{encoded_bucket}?fields={encoded_fields}",
        clouds.endpoints.gcp_storage()
    );
    let writing = method == Method::PATCH;
    send_gcp_json(
        clouds,
        &open.token,
        method,
        &url,
        body,
        step,
        STORAGE_SERVICE,
        true,
    )
    .await
    .map_err(|err| explain_failure(err, &open.bucket, writing))
}

/// Enforces public access prevention on a GCS bucket (`blockGcsBucketPublicAccess`).
pub async fn block_gcs_bucket_public_access(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    bucket: &str,
) -> Result<ResponseOutcome, DbError> {
    let open = open_bucket(clouds, settings, bucket).await?;
    let current = bucket_request(
        clouds,
        &open,
        Method::GET,
        BUCKET_FIELDS,
        None,
        "bucket request",
    )
    .await?;
    if current
        .pointer("/iamConfiguration/publicAccessPrevention")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_lowercase())
        .as_deref()
        == Some("enforced")
    {
        return Ok(ResponseOutcome {
            changed: false,
            summary: format!(
                "Public access prevention is already on for bucket {}; nothing changed.",
                open.bucket
            ),
        });
    }
    bucket_request(
        clouds,
        &open,
        Method::PATCH,
        BUCKET_FIELDS,
        Some(&json!({ "iamConfiguration": { "publicAccessPrevention": "enforced" } })),
        "bucket update",
    )
    .await?;
    Ok(ResponseOutcome {
        changed: true,
        summary: format!(
            "Turned on public access prevention for bucket {}: nothing in it can be read publicly now, whatever its IAM policy or ACLs say.",
            open.bucket
        ),
    })
}

/// Turns on Object Versioning on a GCS bucket (`turnOnGcsBucketVersioning`).
pub async fn turn_on_gcs_bucket_versioning(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    bucket: &str,
) -> Result<ResponseOutcome, DbError> {
    let open = open_bucket(clouds, settings, bucket).await?;
    let current = bucket_request(
        clouds,
        &open,
        Method::GET,
        VERSIONING_FIELDS,
        None,
        "bucket request",
    )
    .await?;
    if current.pointer("/versioning/enabled") == Some(&Value::Bool(true)) {
        return Ok(ResponseOutcome {
            changed: false,
            summary: format!(
                "Object Versioning is already on for bucket {}; nothing changed.",
                open.bucket
            ),
        });
    }
    bucket_request(
        clouds,
        &open,
        Method::PATCH,
        VERSIONING_FIELDS,
        Some(&json!({ "versioning": { "enabled": true } })),
        "bucket update",
    )
    .await?;
    Ok(ResponseOutcome {
        changed: true,
        summary: format!(
            "Turned on Object Versioning for bucket {}: an object overwritten or deleted from now on can be restored from its earlier version.",
            open.bucket
        ),
    })
}

/// Turns on uniform bucket-level access on a GCS bucket (`turnOnGcsUniformAccess`).
pub async fn turn_on_gcs_uniform_access(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    bucket: &str,
) -> Result<ResponseOutcome, DbError> {
    let open = open_bucket(clouds, settings, bucket).await?;
    let current = bucket_request(
        clouds,
        &open,
        Method::GET,
        BUCKET_FIELDS,
        None,
        "bucket request",
    )
    .await?;
    if current.pointer("/iamConfiguration/uniformBucketLevelAccess/enabled")
        == Some(&Value::Bool(true))
    {
        return Ok(ResponseOutcome {
            changed: false,
            summary: format!(
                "Uniform bucket-level access is already on for bucket {}; nothing changed.",
                open.bucket
            ),
        });
    }
    bucket_request(
        clouds,
        &open,
        Method::PATCH,
        BUCKET_FIELDS,
        Some(&json!({ "iamConfiguration": { "uniformBucketLevelAccess": { "enabled": true } } })),
        "bucket update",
    )
    .await?;
    Ok(ResponseOutcome {
        changed: true,
        summary: format!(
            "Turned on uniform bucket-level access for bucket {}: object ACLs grant nothing now, and its IAM policy alone decides who reads it. It can be turned off again for 90 days.",
            open.bucket
        ),
    })
}
