//! AWS Data Security response actions (Node's `AwsDataSecurityResponse.ts`):
//!
//! - `block_s3_bucket_public_access` (`PutPublicAccessBlock`)
//! - `revoke_rds_snapshot_sharing` (`ModifyDBSnapshotAttribute` / `ModifyDBClusterSnapshotAttribute`)
//! - `turn_on_s3_bucket_versioning` (`PutBucketVersioning`)
//! - `enforce_s3_bucket_ownership` (`PutBucketOwnershipControls`)
//! - `turn_on_dynamodb_point_in_time_recovery` (`UpdateContinuousBackups`)

use super::ResponseOutcome;
pub use crate::data_security::cloud::is_aws_region;
use crate::data_security::jobs::is_aws_account_id;
use ou_db_pg::DbError;
use ou_domain_core::cloud_savings::aws::{
    error_code, send_aws_json, send_aws_query, send_aws_rest, sign_in, AwsCall,
};
use ou_domain_core::cloud_savings::cloud::{CloudError, ConnectionSettings, FailureKind};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::cloud_savings::xml::{read_children, read_tags};
use reqwest::Method;
use serde_json::{json, Value};
use std::collections::HashSet;

const RDS_VERSION: &str = "2014-10-31";
const MAX_SNAPSHOT_IDENTIFIER_LENGTH: usize = 255;
const BUCKET_OWNER_ENFORCED: &str = "BucketOwnerEnforced";

/// The four S3 Block Public Access XML tags.
pub const S3_BLOCK_PUBLIC_ACCESS_SETTINGS: [&str; 4] = [
    "BlockPublicAcls",
    "IgnorePublicAcls",
    "BlockPublicPolicy",
    "RestrictPublicBuckets",
];

/// PutPublicAccessBlock XML body enabling all four settings.
pub const S3_BLOCK_ALL_PUBLIC_ACCESS_XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<PublicAccessBlockConfiguration xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><BlockPublicAcls>true</BlockPublicAcls><IgnorePublicAcls>true</IgnorePublicAcls><BlockPublicPolicy>true</BlockPublicPolicy><RestrictPublicBuckets>true</RestrictPublicBuckets></PublicAccessBlockConfiguration>";

/// PutBucketVersioning XML body enabling versioning.
pub const S3_VERSIONING_ENABLED_XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<VersioningConfiguration xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><Status>Enabled</Status></VersioningConfiguration>";

/// PutBucketOwnershipControls XML body enforcing BucketOwnerEnforced.
pub const S3_BUCKET_OWNER_ENFORCED_XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<OwnershipControls xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><Rule><ObjectOwnership>BucketOwnerEnforced</ObjectOwnership></Rule></OwnershipControls>";

/// Returns true when `name` is a valid S3 bucket name (3..=63 lowercase letters, digits, `.`, `-`).
pub fn is_s3_bucket_name(name: &str) -> bool {
    (3..=63).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
}

/// Returns true when `name` is a valid DynamoDB table name (3..=255 letters, digits, `_`, `-`, `.`).
pub fn is_dynamodb_table_name(name: &str) -> bool {
    (3..=255).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn is_snapshot_identifier(identifier: &str) -> bool {
    !identifier.is_empty()
        && identifier.len() <= MAX_SNAPSHOT_IDENTIFIER_LENGTH
        && identifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn say_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [only] => only.clone(),
        [head @ .., last] => format!("{} and {last}", head.join(", ")),
    }
}

fn explain_refusal(error: CloudError, subject: &str, action: &str, what: &str) -> DbError {
    if error.kind == FailureKind::Permission {
        let bucket_note = if what.starts_with("bucket") {
            ", or the bucket is not in the account named"
        } else {
            ""
        };
        return DbError::BadData(format!(
            "AWS refused {action} on {what}: {} may not call it{bucket_note}. Turn on Data security response for the connection, and run its setup command again.",
            subject.to_lowercase()
        ));
    }
    DbError::BadData(error.message)
}

struct BucketTarget {
    bucket: String,
    region: String,
    account_number: String,
}

fn read_bucket_target(
    bucket: &str,
    region: &str,
    account_number: &str,
) -> Result<BucketTarget, DbError> {
    let bucket = bucket.trim().to_string();
    let region = region.trim().to_lowercase();
    let account_number = account_number.trim().to_string();

    if !is_s3_bucket_name(&bucket) {
        let prefix: String = bucket.chars().take(70).collect();
        return Err(DbError::BadData(format!(
            "\"{prefix}\" is not an S3 bucket name."
        )));
    }
    if !is_aws_region(&region) {
        let prefix: String = region.chars().take(40).collect();
        return Err(DbError::BadData(format!(
            "\"{prefix}\" is not an AWS Region."
        )));
    }
    if !is_aws_account_id(&account_number) {
        return Err(DbError::BadData(
            "The bucket's account must be a 12-digit AWS account id.".to_string(),
        ));
    }
    Ok(BucketTarget {
        bucket,
        region,
        account_number,
    })
}

#[allow(clippy::too_many_arguments)]
async fn send_bucket_subresource(
    clouds: &Clouds,
    call: &AwsCall,
    target: &BucketTarget,
    subresource: &str,
    method: Method,
    body: &[u8],
    step: &str,
    safe_to_repeat: bool,
) -> Result<String, CloudError> {
    let path = format!("/{}", target.bucket);
    let answer = send_aws_rest(
        clouds,
        call.keys(),
        "s3",
        &target.region,
        None,
        method,
        &path,
        &[(subresource, "")],
        &[(
            "x-amz-expected-bucket-owner",
            target.account_number.as_str(),
        )],
        body,
        step,
        None,
        safe_to_repeat,
    )
    .await?;
    Ok(answer.text())
}

/// Turns on all four S3 Block Public Access settings (`blockS3BucketPublicAccess`).
pub async fn block_s3_bucket_public_access(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    bucket: &str,
    region: &str,
    account_number: &str,
) -> Result<ResponseOutcome, DbError> {
    let target = read_bucket_target(bucket, region, account_number)?;
    let call = sign_in(clouds, settings, &target.region, &target.account_number)
        .await
        .map_err(|e| DbError::BadData(e.message))?;
    let what = format!("bucket {}", target.bucket);

    let current = match send_bucket_subresource(
        clouds,
        &call,
        &target,
        "publicAccessBlock",
        Method::GET,
        b"",
        "bucket public access block request",
        true,
    )
    .await
    {
        Ok(text) => text,
        Err(err) if error_code(&err.body) == "NoSuchPublicAccessBlockConfiguration" => {
            String::new()
        }
        Err(err) => {
            return Err(explain_refusal(
                err,
                call.subject(),
                "s3:GetBucketPublicAccessBlock",
                &what,
            ));
        }
    };

    let off: Vec<String> = S3_BLOCK_PUBLIC_ACCESS_SETTINGS
        .iter()
        .filter(|setting| {
            read_tags(&current, setting)
                .first()
                .map(|v| v.to_lowercase())
                .as_deref()
                != Some("true")
        })
        .map(|s| (*s).to_string())
        .collect();

    if off.is_empty() {
        return Ok(ResponseOutcome {
            changed: false,
            summary: format!(
                "All four Block Public Access settings of bucket {} were already on; nothing changed.",
                target.bucket
            ),
        });
    }

    send_bucket_subresource(
        clouds,
        &call,
        &target,
        "publicAccessBlock",
        Method::PUT,
        S3_BLOCK_ALL_PUBLIC_ACCESS_XML.as_bytes(),
        "bucket public access block update",
        true,
    )
    .await
    .map_err(|err| explain_refusal(err, call.subject(), "s3:PutBucketPublicAccessBlock", &what))?;

    let verb = if off.len() == 1 { "was" } else { "were" };
    Ok(ResponseOutcome {
        changed: true,
        summary: format!(
            "Turned on all four Block Public Access settings of bucket {} ({} {verb} off).",
            target.bucket,
            say_list(&off)
        ),
    })
}

/// Returns true when AWS reports the RDS manual/cluster snapshot no longer exists.
fn is_snapshot_not_found(error: &CloudError) -> bool {
    matches!(
        error_code(&error.body).as_str(),
        "DBSnapshotNotFound"
            | "DBSnapshotNotFoundFault"
            | "DBClusterSnapshotNotFound"
            | "DBClusterSnapshotNotFoundFault"
    )
}

/// Revokes public (`all`) and non-connected account sharing on a manual RDS/cluster snapshot
/// (`revokeRdsSnapshotSharing`).
pub async fn revoke_rds_snapshot_sharing(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    region: &str,
    snapshot_identifier: &str,
    is_cluster_snapshot: bool,
    connected_account_ids: &[String],
    account_number: Option<&str>,
) -> Result<ResponseOutcome, DbError> {
    let region = region.trim().to_lowercase();
    let identifier = snapshot_identifier.trim();

    if !is_aws_region(&region) {
        let prefix: String = region.chars().take(40).collect();
        return Err(DbError::BadData(format!(
            "\"{prefix}\" is not an AWS Region."
        )));
    }
    if !is_snapshot_identifier(identifier) {
        let prefix: String = identifier.chars().take(70).collect();
        return Err(DbError::BadData(format!(
            "\"{prefix}\" is not the identifier of a manual RDS snapshot."
        )));
    }

    let (describe_action, modify_action, describe_iam, modify_iam, id_param, attribute_tag) =
        if is_cluster_snapshot {
            (
                "DescribeDBClusterSnapshotAttributes",
                "ModifyDBClusterSnapshotAttribute",
                "rds:DescribeDBClusterSnapshotAttributes",
                "rds:ModifyDBClusterSnapshotAttribute",
                "DBClusterSnapshotIdentifier",
                "DBClusterSnapshotAttribute",
            )
        } else {
            (
                "DescribeDBSnapshotAttributes",
                "ModifyDBSnapshotAttribute",
                "rds:DescribeDBSnapshotAttributes",
                "rds:ModifyDBSnapshotAttribute",
                "DBSnapshotIdentifier",
                "DBSnapshotAttribute",
            )
        };

    let call = sign_in(clouds, settings, &region, account_number.unwrap_or(""))
        .await
        .map_err(|e| DbError::BadData(e.message))?;
    let what = format!("snapshot {identifier}");

    let describe_xml = match send_aws_query(
        clouds,
        call.keys(),
        "rds",
        &region,
        None,
        &[
            ("Version", RDS_VERSION.to_string()),
            ("Action", describe_action.to_string()),
            (id_param, identifier.to_string()),
        ],
        "snapshot share request",
        true,
    )
    .await
    {
        Ok(xml) => xml,
        Err(err) if is_snapshot_not_found(&err) => {
            return Ok(ResponseOutcome {
                changed: false,
                summary: format!("Snapshot {identifier} was not found in AWS; nothing to revoke."),
            });
        }
        Err(err) => return Err(explain_refusal(err, call.subject(), describe_iam, &what)),
    };

    let restore: Vec<String> = read_tags(&describe_xml, attribute_tag)
        .into_iter()
        .filter(|attr| {
            read_children(attr, "AttributeName")
                .first()
                .map(String::as_str)
                == Some("restore")
        })
        .flat_map(|attr| read_tags(&attr, "AttributeValue"))
        .collect();

    let mut connected: HashSet<String> = connected_account_ids
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| is_aws_account_id(s))
        .collect();
    if let Some(acct) = account_number
        .map(str::trim)
        .filter(|s| is_aws_account_id(s))
    {
        connected.insert(acct.to_string());
    }

    let mut seen_remove: HashSet<String> = HashSet::new();
    let mut to_remove: Vec<String> = Vec::new();
    let mut kept: Vec<String> = Vec::new();
    for val in restore {
        if val == "all" || !connected.contains(&val) {
            if seen_remove.insert(val.clone()) {
                to_remove.push(val);
            }
        } else {
            kept.push(val);
        }
    }

    if to_remove.is_empty() {
        return Ok(ResponseOutcome {
            changed: false,
            summary: format!(
                "Snapshot {identifier} is neither public nor shared outside the connected accounts; nothing changed."
            ),
        });
    }

    let mut fields: Vec<(String, String)> = vec![
        ("Version".to_string(), RDS_VERSION.to_string()),
        ("Action".to_string(), modify_action.to_string()),
        (id_param.to_string(), identifier.to_string()),
        ("AttributeName".to_string(), "restore".to_string()),
    ];
    for (idx, value) in to_remove.iter().enumerate() {
        fields.push((
            format!("ValuesToRemove.AttributeValue.{}", idx + 1),
            value.clone(),
        ));
    }
    let field_refs: Vec<(&str, String)> = fields
        .iter()
        .map(|(k, v)| (k.as_str(), v.clone()))
        .collect();

    if let Err(err) = send_aws_query(
        clouds,
        call.keys(),
        "rds",
        &region,
        None,
        &field_refs,
        "snapshot share update",
        true,
    )
    .await
    {
        if is_snapshot_not_found(&err) {
            return Ok(ResponseOutcome {
                changed: false,
                summary: format!("Snapshot {identifier} was not found in AWS; nothing to revoke."),
            });
        }
        return Err(explain_refusal(err, call.subject(), modify_iam, &what));
    }

    let mut removed: Vec<String> = Vec::new();
    if to_remove.iter().any(|v| v == "all") {
        removed.push("everyone (it was public)".to_string());
    }
    for acct in to_remove.iter().filter(|v| v.as_str() != "all") {
        removed.push(format!("account {acct}"));
    }
    let stays = if kept.is_empty() {
        String::new()
    } else {
        let noun = if kept.len() == 1 {
            "account"
        } else {
            "accounts"
        };
        format!(
            " It stays shared with the connected {noun} {}.",
            say_list(&kept)
        )
    };
    Ok(ResponseOutcome {
        changed: true,
        summary: format!(
            "Stopped sharing snapshot {identifier} with {}.{stays}",
            say_list(&removed)
        ),
    })
}

/// Turns on S3 bucket versioning (`turnOnS3BucketVersioning`).
pub async fn turn_on_s3_bucket_versioning(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    bucket: &str,
    region: &str,
    account_number: &str,
) -> Result<ResponseOutcome, DbError> {
    let target = read_bucket_target(bucket, region, account_number)?;
    let call = sign_in(clouds, settings, &target.region, &target.account_number)
        .await
        .map_err(|e| DbError::BadData(e.message))?;
    let what = format!("bucket {}", target.bucket);

    let xml = send_bucket_subresource(
        clouds,
        &call,
        &target,
        "versioning",
        Method::GET,
        b"",
        "bucket versioning request",
        true,
    )
    .await
    .map_err(|err| explain_refusal(err, call.subject(), "s3:GetBucketVersioning", &what))?;

    let status = read_tags(&xml, "Status")
        .into_iter()
        .next()
        .unwrap_or_default();
    if status == "Enabled" {
        return Ok(ResponseOutcome {
            changed: false,
            summary: format!(
                "Versioning was already on for bucket {}; nothing changed.",
                target.bucket
            ),
        });
    }

    send_bucket_subresource(
        clouds,
        &call,
        &target,
        "versioning",
        Method::PUT,
        S3_VERSIONING_ENABLED_XML.as_bytes(),
        "bucket versioning update",
        true,
    )
    .await
    .map_err(|err| explain_refusal(err, call.subject(), "s3:PutBucketVersioning", &what))?;

    let summary = if status == "Suspended" {
        format!(
            "Turned versioning back on for bucket {}: it was suspended. An object overwritten or deleted from now on can be restored from its earlier version.",
            target.bucket
        )
    } else {
        format!(
            "Turned on versioning for bucket {}: an object overwritten or deleted from now on can be restored from its earlier version.",
            target.bucket
        )
    };
    Ok(ResponseOutcome {
        changed: true,
        summary,
    })
}

/// Enforces S3 BucketOwnerEnforced ownership (`enforceS3BucketOwnership`).
pub async fn enforce_s3_bucket_ownership(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    bucket: &str,
    region: &str,
    account_number: &str,
) -> Result<ResponseOutcome, DbError> {
    let target = read_bucket_target(bucket, region, account_number)?;
    let call = sign_in(clouds, settings, &target.region, &target.account_number)
        .await
        .map_err(|e| DbError::BadData(e.message))?;
    let what = format!("bucket {}", target.bucket);

    let ownership = match send_bucket_subresource(
        clouds,
        &call,
        &target,
        "ownershipControls",
        Method::GET,
        b"",
        "bucket ownership request",
        true,
    )
    .await
    {
        Ok(xml) => read_tags(&xml, "ObjectOwnership")
            .into_iter()
            .next()
            .unwrap_or_default(),
        Err(err) if error_code(&err.body) == "OwnershipControlsNotFoundError" => String::new(),
        Err(err) => {
            return Err(explain_refusal(
                err,
                call.subject(),
                "s3:GetBucketOwnershipControls",
                &what,
            ));
        }
    };

    if ownership == BUCKET_OWNER_ENFORCED {
        return Ok(ResponseOutcome {
            changed: false,
            summary: format!(
                "Object ACLs were already off for bucket {}; nothing changed.",
                target.bucket
            ),
        });
    }

    if let Err(err) = send_bucket_subresource(
        clouds,
        &call,
        &target,
        "ownershipControls",
        Method::PUT,
        S3_BUCKET_OWNER_ENFORCED_XML.as_bytes(),
        "bucket ownership update",
        true,
    )
    .await
    {
        if error_code(&err.body) == "InvalidBucketAclWithObjectOwnership" {
            return Err(DbError::BadData(format!(
                "S3 will not turn off object ACLs for bucket {} while the bucket's own ACL grants access to another account or to everyone. Grant that access in the bucket policy instead, remove it from the ACL, then try again.",
                target.bucket
            )));
        }
        return Err(explain_refusal(
            err,
            call.subject(),
            "s3:PutBucketOwnershipControls",
            &what,
        ));
    }

    let was = if ownership.is_empty() {
        String::new()
    } else {
        format!(" (its Object Ownership was {ownership})")
    };
    Ok(ResponseOutcome {
        changed: true,
        summary: format!(
            "Turned off object ACLs for bucket {}{was}: the bucket's policy alone decides who reads it now.",
            target.bucket
        ),
    })
}

/// Turns on DynamoDB point-in-time recovery (`turnOnDynamoDbPointInTimeRecovery`).
pub async fn turn_on_dynamodb_point_in_time_recovery(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    table: &str,
    region: &str,
    account_number: Option<&str>,
) -> Result<ResponseOutcome, DbError> {
    let table = table.trim();
    let region = region.trim().to_lowercase();

    if !is_dynamodb_table_name(table) {
        let prefix: String = table.chars().take(70).collect();
        return Err(DbError::BadData(format!(
            "\"{prefix}\" is not a DynamoDB table name."
        )));
    }
    if !is_aws_region(&region) {
        let prefix: String = region.chars().take(40).collect();
        return Err(DbError::BadData(format!(
            "\"{prefix}\" is not an AWS Region."
        )));
    }

    let call = sign_in(clouds, settings, &region, account_number.unwrap_or(""))
        .await
        .map_err(|e| DbError::BadData(e.message))?;
    let what = format!("table {table}");

    let described = send_aws_json(
        clouds,
        call.keys(),
        "dynamodb",
        &region,
        None,
        "DynamoDB_20120810.DescribeContinuousBackups",
        "1.0",
        &json!({ "TableName": table }),
        "table backup request",
        true,
    )
    .await
    .map_err(|err| {
        explain_refusal(
            err,
            call.subject(),
            "dynamodb:DescribeContinuousBackups",
            &what,
        )
    })?;

    let status = described
        .pointer("/ContinuousBackupsDescription/PointInTimeRecoveryDescription/PointInTimeRecoveryStatus")
        .and_then(Value::as_str)
        .unwrap_or_default();

    if status == "ENABLED" || status == "ENABLING" {
        let state = if status == "ENABLED" {
            "on"
        } else {
            "being turned on"
        };
        return Ok(ResponseOutcome {
            changed: false,
            summary: format!(
                "Point-in-time recovery was already {state} for table {table}; nothing changed."
            ),
        });
    }

    if let Err(err) = send_aws_json(
        clouds,
        call.keys(),
        "dynamodb",
        &region,
        None,
        "DynamoDB_20120810.UpdateContinuousBackups",
        "1.0",
        &json!({
            "TableName": table,
            "PointInTimeRecoverySpecification": { "PointInTimeRecoveryEnabled": true }
        }),
        "table backup update",
        true,
    )
    .await
    {
        if error_code(&err.body) == "ContinuousBackupsUnavailableException" {
            return Err(DbError::BadData(format!(
                "DynamoDB cannot turn on point-in-time recovery for table {table} yet: its backups are still being set up. Try again in a few minutes."
            )));
        }
        return Err(explain_refusal(
            err,
            call.subject(),
            "dynamodb:UpdateContinuousBackups",
            &what,
        ));
    }

    Ok(ResponseOutcome {
        changed: true,
        summary: format!(
            "Turned on point-in-time recovery for table {table}: it can be restored to any second of the last 35 days."
        ),
    })
}
