//! Data Security's eight cloud store response actions (Node's
//! `Types/DataSecurity/DataSecurityResponseAction.ts` & `DataSecurityResponseFeed.ts`).

use super::ResponseOutcome;
use crate::data_security::kinds::kind;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Connection config field that enables opt-in Data Security response actions.
pub const DATA_SECURITY_RESPONSE_FIELD_KEY: &str = "dataSecurityResponse";

/// Returns true when the cloud connection's `dataSecurityResponse` setting is `"block"`.
pub fn is_response_on(value: Option<&Value>) -> bool {
    value.and_then(Value::as_str) == Some("block")
}

/// One of Data Security's eight configuration-only cloud response actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ResponseAction {
    /// Block public access on S3, Azure Storage, or GCS.
    #[serde(rename = "Block public access")]
    BlockPublicAccess,
    /// Revoke public/external sharing on RDS/Aurora/DocumentDB manual snapshots.
    #[serde(rename = "Revoke sharing")]
    RevokeSharing,
    /// Turn on bucket versioning on S3 or GCS.
    #[serde(rename = "Turn on versioning")]
    TurnOnVersioning,
    /// Turn on 14-day blob & container soft delete on Azure Storage.
    #[serde(rename = "Turn on soft delete")]
    TurnOnSoftDelete,
    /// Enforce BucketOwnerEnforced object ownership on S3.
    #[serde(rename = "Turn off object ACLs")]
    TurnOffObjectAcls,
    /// Turn on uniform bucket-level access on GCS.
    #[serde(rename = "Turn on uniform access")]
    TurnOnUniformAccess,
    /// Require HTTPS and TLS >= 1.2 on Azure Storage.
    #[serde(rename = "Require secure transfer")]
    RequireSecureTransfer,
    /// Turn on point-in-time recovery on DynamoDB.
    #[serde(rename = "Turn on point-in-time recovery")]
    TurnOnPointInTimeRecovery,
}

/// Every response action in canonical display order (`ALL_DATA_SECURITY_RESPONSE_ACTIONS`).
pub const ALL_RESPONSE_ACTIONS: [ResponseAction; 8] = [
    ResponseAction::BlockPublicAccess,
    ResponseAction::RevokeSharing,
    ResponseAction::TurnOnVersioning,
    ResponseAction::TurnOnSoftDelete,
    ResponseAction::TurnOffObjectAcls,
    ResponseAction::TurnOnUniformAccess,
    ResponseAction::RequireSecureTransfer,
    ResponseAction::TurnOnPointInTimeRecovery,
];

/// Actions that close an exposure — the internet, or accounts outside — rather than harden a store
/// (`EXPOSURE_RESPONSE_ACTIONS`).
pub const EXPOSURE_RESPONSE_ACTIONS: [ResponseAction; 2] = [
    ResponseAction::BlockPublicAccess,
    ResponseAction::RevokeSharing,
];

/// What `action` changes on a store of `store_kind`, in a sentence a person reads before
/// confirming it — and what stops working as a result (`describeDataSecurityResponseAction`).
pub fn describe_response_action(action: ResponseAction, store_kind: Option<&str>) -> &'static str {
    match action {
        ResponseAction::BlockPublicAccess => match store_kind {
            Some(kind::AZURE_STORAGE_ACCOUNT) => "Turns off anonymous blob access on the storage account, so no container is readable by anyone on the internet. Anything that reads it without a key stops working. No blob is changed.",
            Some(kind::GCP_STORAGE_BUCKET) => "Enforces public access prevention on the bucket, so nobody on the internet can read it. Anything that reads it publicly stops working. No object is changed.",
            _ => "Turns on the bucket's four Block Public Access settings, so nobody on the internet can read it. Anything that reads it publicly - a website, a download link - stops working. No object is changed.",
        },
        ResponseAction::TurnOnVersioning => {
            if store_kind == Some(kind::GCP_STORAGE_BUCKET) {
                "Turns on Object Versioning for the bucket, so an object that is overwritten or deleted can be restored from its earlier version. Earlier versions are kept, and billed, until a lifecycle rule removes them. No object is changed."
            } else {
                "Turns on versioning for the bucket, so an object that is overwritten or deleted can be restored from its earlier version. Earlier versions are kept, and billed, until a lifecycle rule removes them. No object is changed."
            }
        }
        ResponseAction::TurnOnSoftDelete => "Turns on soft delete for the storage account's blobs and containers, for 14 days: a deleted blob or container can be restored in that time. Deleted data is kept, and billed, for those 14 days. No blob is changed.",
        ResponseAction::TurnOffObjectAcls => "Sets the bucket's Object Ownership to Bucket owner enforced: object ACLs no longer grant access, and the bucket's policy alone decides who reads it. Anything that is given access through an ACL - another account, a public link - stops working. No object is changed.",
        ResponseAction::TurnOnUniformAccess => "Turns on uniform bucket-level access: object ACLs no longer grant access, and the bucket's IAM policy alone decides who reads it. Anything that is given access through an ACL stops working, and after 90 days it cannot be turned off again. No object is changed.",
        ResponseAction::RequireSecureTransfer => "Turns on Secure transfer required, and sets the minimum TLS version to 1.2, on the storage account: it then takes HTTPS only, with TLS 1.2 or later. Anything that connects over HTTP, or with older TLS, stops working. No blob is changed.",
        ResponseAction::TurnOnPointInTimeRecovery => "Turns on point-in-time recovery for the table, so it can be restored to any second of the last 35 days. AWS bills it by the table's size. No item is changed.",
        ResponseAction::RevokeSharing => {
            if store_kind == Some(kind::AWS_RDS_SNAPSHOT) {
                "Stops sharing the snapshot with everyone, and with any account outside the ones this project has connected. The snapshot itself is not changed."
            } else {
                "Stops sharing every manual snapshot of it with everyone, and with any account outside the ones this project has connected. No snapshot or database is changed."
            }
        }
    }
}

impl ResponseAction {
    /// Exact wire string as Node's `DataSecurityResponseAction` enum writes it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BlockPublicAccess => "Block public access",
            Self::RevokeSharing => "Revoke sharing",
            Self::TurnOnVersioning => "Turn on versioning",
            Self::TurnOnSoftDelete => "Turn on soft delete",
            Self::TurnOffObjectAcls => "Turn off object ACLs",
            Self::TurnOnUniformAccess => "Turn on uniform access",
            Self::RequireSecureTransfer => "Require secure transfer",
            Self::TurnOnPointInTimeRecovery => "Turn on point-in-time recovery",
        }
    }

    /// Parses an action string from JSON input.
    pub fn parse(raw: &str) -> Option<Self> {
        ALL_RESPONSE_ACTIONS
            .into_iter()
            .find(|action| action.as_str() == raw)
    }

    /// Store kinds this action applies to (`DATA_SECURITY_RESPONSE_ACTION_KINDS`).
    pub const fn supported_kinds(self) -> &'static [&'static str] {
        match self {
            Self::BlockPublicAccess => &[
                kind::AWS_S3_BUCKET,
                kind::AZURE_STORAGE_ACCOUNT,
                kind::GCP_STORAGE_BUCKET,
            ],
            Self::RevokeSharing => &[
                kind::AWS_RDS_SNAPSHOT,
                kind::AWS_RDS_INSTANCE,
                kind::AWS_RDS_CLUSTER,
                kind::AWS_DOCUMENTDB_CLUSTER,
            ],
            Self::TurnOnVersioning => &[kind::AWS_S3_BUCKET, kind::GCP_STORAGE_BUCKET],
            Self::TurnOnSoftDelete => &[kind::AZURE_STORAGE_ACCOUNT],
            Self::TurnOffObjectAcls => &[kind::AWS_S3_BUCKET],
            Self::TurnOnUniformAccess => &[kind::GCP_STORAGE_BUCKET],
            Self::RequireSecureTransfer => &[kind::AZURE_STORAGE_ACCOUNT],
            Self::TurnOnPointInTimeRecovery => &[kind::AWS_DYNAMODB_TABLE],
        }
    }

    /// Issue check IDs fixed by this action (`DATA_SECURITY_RESPONSE_ACTION_CHECKS`).
    pub const fn fixed_checks(self) -> &'static [&'static str] {
        match self {
            Self::BlockPublicAccess => {
                &["public-read", "public-write", "public-access-not-blocked"]
            }
            Self::RevokeSharing => &["snapshot-public", "snapshot-shared-externally"],
            Self::TurnOnVersioning | Self::TurnOnSoftDelete => &["deleted-data-not-recoverable"],
            Self::TurnOffObjectAcls | Self::TurnOnUniformAccess => &["object-acls-enabled"],
            Self::RequireSecureTransfer => &["encryption-in-transit-not-enforced", "weak-tls"],
            Self::TurnOnPointInTimeRecovery => &["no-point-in-time-recovery"],
        }
    }
}

/// Store kinds whose snapshots are RDS cluster snapshots (`CLUSTER_SNAPSHOT_DATA_STORE_KINDS`).
pub fn is_cluster_snapshot_kind(store_kind: Option<&str>) -> bool {
    matches!(
        store_kind,
        Some(kind::AWS_RDS_CLUSTER | kind::AWS_DOCUMENTDB_CLUSTER)
    )
}

/// Response actions supported by `store_kind` (`getDataSecurityResponseActions`).
pub fn actions_for_kind(store_kind: Option<&str>) -> Vec<ResponseAction> {
    let Some(store_kind) = store_kind else {
        return Vec::new();
    };
    ALL_RESPONSE_ACTIONS
        .into_iter()
        .filter(|action| action.supported_kinds().contains(&store_kind))
        .collect()
}

/// Response action that fixes `check_id` on `store_kind`, if any
/// (`getDataSecurityResponseActionForIssue`).
pub fn action_for_issue(
    check_id: Option<&str>,
    store_kind: Option<&str>,
) -> Option<ResponseAction> {
    let check_id = check_id?;
    actions_for_kind(store_kind)
        .into_iter()
        .find(|action| action.fixed_checks().contains(&check_id))
}

/// Why a store cannot take a response action right now (`DataSecurityResponseUnavailableReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnavailableReason {
    /// Store was not discovered through a cloud connection.
    NotThroughACloud,
    /// Store's cloud connection is deleted or disabled.
    ConnectionGone,
    /// Store's cloud connection has Data security response turned off.
    ResponseOff,
    /// Store is marked public by design; public access stays as configured.
    PublicByDesign,
}

/// Availability of one action on a store (`DataSecurityResponseActionAvailability`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionAvailability {
    /// The response action.
    pub action: ResponseAction,
    /// Whether the action can be run right now.
    pub is_available: bool,
    /// Reason when `is_available` is false.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<UnavailableReason>,
}

/// Response availability payload for `POST /api/data-store/:id/response-actions`
/// (`DataSecurityResponseAvailability`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponseAvailability {
    /// Actions supported for this store's kind, with availability and reason.
    pub actions: Vec<ActionAvailability>,
    /// Present when `unavailableReason == ResponseOff` so the UI links to the connection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloud_connection_id: Option<String>,
}

/// Store timeline markdown written when a response action runs
/// (`getResponseActionStoreFeedMarkdown`).
pub fn store_feed_markdown(action: ResponseAction, outcome: &ResponseOutcome) -> MarkdownText {
    if outcome.changed {
        FeedMarkdown::template(
            &[
                "**",
                "**, through the store's cloud connection: ",
                " The store is being checked again.",
            ],
            &[
                MarkdownArg::Text(action.as_str()),
                MarkdownArg::Text(&outcome.summary),
            ],
        )
    } else {
        FeedMarkdown::template(
            &["**", "** changed nothing: ", ""],
            &[
                MarkdownArg::Text(action.as_str()),
                MarkdownArg::Text(&outcome.summary),
            ],
        )
    }
}

/// Issue timeline markdown written when a person runs a response action from an issue.
pub fn issue_feed_markdown(action: ResponseAction, outcome: &ResponseOutcome) -> MarkdownText {
    if outcome.changed {
        FeedMarkdown::template(
            &[
                "**",
                "** on the store, through its cloud connection: ",
                " The store is being checked again.",
            ],
            &[
                MarkdownArg::Text(action.as_str()),
                MarkdownArg::Text(&outcome.summary),
            ],
        )
    } else {
        FeedMarkdown::template(
            &["**", "** on the store changed nothing: ", ""],
            &[
                MarkdownArg::Text(action.as_str()),
                MarkdownArg::Text(&outcome.summary),
            ],
        )
    }
}

/// Validation refusal when a caller passes an unrecognized action name.
pub fn invalid_action_message() -> String {
    let names = ALL_RESPONSE_ACTIONS
        .iter()
        .map(|action| format!("\"{}\"", action.as_str()))
        .collect::<Vec<_>>()
        .join(", ");
    format!("Choose one of the response actions: {names}.")
}
