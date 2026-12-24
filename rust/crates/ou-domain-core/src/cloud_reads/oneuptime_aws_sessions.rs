//! OneUptime's own AWS sessions, told exactly (Node's `OneUptimeAwsSessions.ts`, `#10427`,
//! `#10428`).
//!
//! OneUptime reads a customer's AWS accounts — and Data Security's responses change them —
//! through the cloud connection's role, in a session it names `OneUptime-<connection id>`
//! ([`crate::cloud_savings::aws::role_session_name`]). A session's name is chosen by whoever
//! signs in, so a name proves nothing. What only OneUptime holds is the temporary key AWS
//! handed it (`ASIA...`): CloudTrail records on every call the key it was signed with
//! (`userIdentity.accessKeyId`), and only the holder of the key's secret can sign with it.
//!
//! - Each time OneUptime signs in to a saved Cloud Connect connection's role, [`remember`]
//!   stores the temporary key's ID — never its secret or session token — with the project,
//!   connection, role ARN, purpose (`cloud-connect`), and session life in the shared cache
//!   until two hours after the session ends.
//! - [`is_oneuptime_aws_session`] accepts a call only when it was signed with one of those
//!   remembered keys for `cloud-connect`, made while that session lasted (within 5 minutes of
//!   clock skew either side), in the exact session name for that key's connection, on that
//!   connection's role (partition, account, case-insensitive role name), and nothing in the
//!   record says another made the session or call (no `sourceIdentity`, `invokedBy`,
//!   `onBehalfOf`, or `webIdentityProvider`). Anything short of that is anyone's.

use super::changes::{ChangeKind, CloudChange};
use crate::cloud_savings::aws::role_session_name;
use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use ou_model_hooks::js;
use ou_security::log_parsers::format::{SecurityLogFormat, SECURITY_LOG_FORMAT_ATTRIBUTE};
use ou_security::log_parsers::js::js_date_parse;
use ou_security::log_parsers::log_line::{cut_text, MAX_EVENT_MESSAGE_LENGTH};
use ou_security::normalized_event::NormalizedEvent;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// Who acted on a security event when it was OneUptime itself (`ONEUPTIME_ACTOR_ATTRIBUTE`).
pub const ONEUPTIME_ACTOR_ATTRIBUTE: &str = "oneuptime.actor";
/// The value stamped on [`ONEUPTIME_ACTOR_ATTRIBUTE`] (`ONEUPTIME_ACTOR_VALUE`).
pub const ONEUPTIME_ACTOR_VALUE: &str = "oneuptime";
/// The cloud connection whose session made the call (`ONEUPTIME_ACTOR_CONNECTION_ATTRIBUTE`).
pub const ONEUPTIME_ACTOR_CONNECTION_ATTRIBUTE: &str = "oneuptime.actor.cloud_connection_id";
/// Every key an arriving security event may not set itself (`ONEUPTIME_ACTOR_ATTRIBUTES`).
pub const ONEUPTIME_ACTOR_ATTRIBUTES: [&str; 2] = [
    ONEUPTIME_ACTOR_ATTRIBUTE,
    ONEUPTIME_ACTOR_CONNECTION_ATTRIBUTE,
];

/// Cache namespace for remembered AWS temporary key IDs (`NAMESPACE`).
pub const ONEUPTIME_AWS_SESSION_NAMESPACE: &str = "oneuptime-aws-session";

/// How long a key's ID is remembered after its session ends (2 hours).
pub const ONEUPTIME_AWS_SESSION_KEPT_AFTER_EXPIRY_MS: i64 = 2 * 60 * 60 * 1000;

/// How far the cloud's clock and OneUptime's may differ (5 minutes either side).
pub const ONEUPTIME_AWS_SESSION_CLOCK_SKEW_MS: i64 = 5 * 60 * 1000;

/// The longest session AWS hands out (12 hours): no session is taken to last longer.
pub const ONEUPTIME_AWS_SESSION_LONGEST_MS: i64 = 12 * 60 * 60 * 1000;

/// Keys asked of the shared cache in one round trip (`RECALL_BATCH`).
const RECALL_BATCH: usize = 500;

/// What a sign-in to a customer's AWS role is for (`AwsRolePurpose`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AwsRolePurpose {
    /// Cloud Connect: a connection's reads, savings actions, and Data Security responses.
    #[serde(rename = "cloud-connect")]
    CloudConnect,
    /// A project's Amazon SES role — never recognized as a Cloud Connect session.
    #[serde(rename = "amazon-ses")]
    AmazonSes,
}

/// What OneUptime remembers of a temporary key AWS handed it (`OneUptimeAwsSessionKey`).
/// Holds only the connection, role, purpose, and life — never the key's secret or token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OneUptimeAwsSessionKey {
    pub connection_id: String,
    pub role_arn: String,
    pub purpose: AwsRolePurpose,
    pub issued_at_ms: i64,
    pub expires_at_ms: i64,
}

/// Who signed an AWS call, as CloudTrail records it (`AwsCallerSession`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AwsCallerSession {
    /// `userIdentity.type` (e.g. `"AssumedRole"`, `"IAMUser"`).
    pub kind: String,
    /// `userIdentity.arn`.
    pub arn: String,
    /// `userIdentity.accountId`.
    pub account_id: String,
    /// `userIdentity.principalId`.
    pub principal_id: String,
    /// `userIdentity.accessKeyId`.
    pub access_key_id: String,
    /// `userIdentity.sessionContext.sessionIssuer.arn`.
    pub issuer_arn: String,
    /// `userIdentity.sessionContext.sourceIdentity`.
    pub source_identity: String,
    /// `userIdentity.invokedBy`.
    pub invoked_by: String,
    /// `userIdentity.onBehalfOf.userId`.
    pub on_behalf_of: String,
    /// `userIdentity.sessionContext.webIdFederationData.federatedProvider`.
    pub web_identity_provider: String,
}

/// Parsed `arn:<partition>:sts::<account>:assumed-role/<role>/<session>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssumedRoleArn {
    pub partition: String,
    pub account_id: String,
    pub role_name: String,
    pub session_name: String,
}

/// Parsed `arn:<partition>:iam::<account>:role/<path/><role>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleArn {
    pub partition: String,
    pub account_id: String,
    pub role_name: String,
}

/// Inputs to [`remember`].
#[derive(Debug, Clone, Copy)]
pub struct RememberAwsSession<'a> {
    pub project_id: &'a str,
    pub connection_id: &'a str,
    pub role_arn: &'a str,
    pub purpose: AwsRolePurpose,
    pub access_key_id: &'a str,
    pub issued_at_ms: i64,
    pub expires_at_ms: i64,
}

fn is_aws_partition_segment(partition: &str) -> bool {
    partition
        .strip_prefix("aws")
        .is_some_and(|rest| rest.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'))
}

fn is_twelve_digits(account: &str) -> bool {
    account.len() == 12 && account.bytes().all(|b| b.is_ascii_digit())
}

/// Parses `arn:aws[a-z-]*:sts::<12-digit account>:assumed-role/<role>/<session>`, in O(N) time
/// (`parseAssumedRoleArn`).
pub fn parse_assumed_role_arn(arn: &str) -> Option<AssumedRoleArn> {
    let trimmed = js::trim(arn);
    let mut parts = trimmed.splitn(6, ':');
    let prefix = parts.next()?;
    let partition = parts.next()?;
    let service = parts.next()?;
    let region = parts.next()?;
    let account_id = parts.next()?;
    let resource = parts.next()?;

    if prefix != "arn"
        || !is_aws_partition_segment(partition)
        || service != "sts"
        || !region.is_empty()
        || !is_twelve_digits(account_id)
    {
        return None;
    }

    let rest = resource.strip_prefix("assumed-role/")?;
    let (role_name, session_name) = rest.split_once('/')?;
    if role_name.is_empty() || session_name.is_empty() || session_name.contains('/') {
        return None;
    }

    Some(AssumedRoleArn {
        partition: partition.to_string(),
        account_id: account_id.to_string(),
        role_name: role_name.to_string(),
        session_name: session_name.to_string(),
    })
}

/// Parses `arn:aws[a-z-]*:iam::<12-digit account>:role/<path/><role>`, where the role's name is
/// its last path segment (`parseRoleArn`).
pub fn parse_role_arn(arn: &str) -> Option<RoleArn> {
    let trimmed = js::trim(arn);
    let mut parts = trimmed.splitn(6, ':');
    let prefix = parts.next()?;
    let partition = parts.next()?;
    let service = parts.next()?;
    let region = parts.next()?;
    let account_id = parts.next()?;
    let resource = parts.next()?;

    if prefix != "arn"
        || !is_aws_partition_segment(partition)
        || service != "iam"
        || !region.is_empty()
        || !is_twelve_digits(account_id)
    {
        return None;
    }

    let path = resource.strip_prefix("role/")?;
    let role_name = path.rsplit('/').next()?;
    if role_name.is_empty() {
        return None;
    }

    Some(RoleArn {
        partition: partition.to_string(),
        account_id: account_id.to_string(),
        role_name: role_name.to_string(),
    })
}

fn text_of(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => js::trim(text).to_string(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(flag)) => flag.to_string(),
        _ => String::new(),
    }
}

fn object_of(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(Value::as_object)
}

/// Extracts who signed a call from a CloudTrail record (`readAwsCallerSessionOfRecord`).
pub fn read_aws_caller_session_of_record(record: &Map<String, Value>) -> AwsCallerSession {
    let identity = object_of(record.get("userIdentity"));
    let context = identity.and_then(|id| object_of(id.get("sessionContext")));
    let issuer = context.and_then(|ctx| object_of(ctx.get("sessionIssuer")));
    let on_behalf_of = identity.and_then(|id| object_of(id.get("onBehalfOf")));
    let web_id = context.and_then(|ctx| object_of(ctx.get("webIdFederationData")));

    AwsCallerSession {
        kind: text_of(identity.and_then(|id| id.get("type"))),
        arn: text_of(identity.and_then(|id| id.get("arn"))),
        account_id: text_of(identity.and_then(|id| id.get("accountId"))),
        principal_id: text_of(identity.and_then(|id| id.get("principalId"))),
        access_key_id: text_of(identity.and_then(|id| id.get("accessKeyId"))),
        issuer_arn: text_of(issuer.and_then(|obj| obj.get("arn"))),
        source_identity: text_of(context.and_then(|ctx| ctx.get("sourceIdentity"))),
        invoked_by: text_of(identity.and_then(|id| id.get("invokedBy"))),
        on_behalf_of: text_of(on_behalf_of.and_then(|obj| obj.get("userId"))),
        web_identity_provider: text_of(web_id.and_then(|obj| obj.get("federatedProvider"))),
    }
}

/// Extracts who signed a call from a security event's flattened attributes
/// (`readAwsCallerSessionOfAttributes`).
pub fn read_aws_caller_session_of_attributes(attributes: &Map<String, Value>) -> AwsCallerSession {
    let read = |key: &str| text_of(attributes.get(key));

    AwsCallerSession {
        kind: read("userIdentity.type"),
        arn: read("userIdentity.arn"),
        account_id: read("userIdentity.accountId"),
        principal_id: read("userIdentity.principalId"),
        access_key_id: read("userIdentity.accessKeyId"),
        issuer_arn: read("userIdentity.sessionContext.sessionIssuer.arn"),
        source_identity: read("userIdentity.sessionContext.sourceIdentity"),
        invoked_by: read("userIdentity.invokedBy"),
        on_behalf_of: read("userIdentity.onBehalfOf.userId"),
        web_identity_provider: read(
            "userIdentity.sessionContext.webIdFederationData.federatedProvider",
        ),
    }
}

fn read_call_time(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = text_of(value);
    if text.is_empty() {
        return None;
    }
    js_date_parse(&text)
}

fn describe_own_call(attributes: &Map<String, Value>) -> &'static str {
    let read_only = text_of(attributes.get("readOnly")).to_lowercase();
    if read_only == "true" {
        "OneUptime's own read"
    } else if read_only == "false" {
        "OneUptime's own change"
    } else {
        "OneUptime's own call"
    }
}

/// Whether a call could be OneUptime's own at all — an assumed role session signed with a key,
/// with nothing saying another made the session or call (`couldBeOneUptimeAwsSession`).
pub fn could_be_oneuptime_aws_session(caller: &AwsCallerSession) -> bool {
    caller.kind == "AssumedRole"
        && !caller.access_key_id.is_empty()
        && caller.source_identity.is_empty()
        && caller.invoked_by.is_empty()
        && caller.on_behalf_of.is_empty()
        && caller.web_identity_provider.is_empty()
        && parse_assumed_role_arn(&caller.arn).is_some()
}

fn is_same_role(
    a_partition: &str,
    a_account: &str,
    a_name: &str,
    b_partition: &str,
    b_account: &str,
    b_name: &str,
) -> bool {
    a_partition == b_partition
        && a_account == b_account
        && a_name.to_lowercase() == b_name.to_lowercase()
}

/// Whether the call was made while the session lasted, give or take clock skew
/// (`isWithinOneUptimeAwsSession`).
pub fn is_within_oneuptime_aws_session(
    called_at: Option<DateTime<Utc>>,
    remembered: &OneUptimeAwsSessionKey,
) -> bool {
    let Some(called_at) = called_at else {
        return false;
    };
    let time = called_at.timestamp_millis();
    time >= remembered
        .issued_at_ms
        .saturating_sub(ONEUPTIME_AWS_SESSION_CLOCK_SKEW_MS)
        && time
            <= remembered
                .expires_at_ms
                .saturating_add(ONEUPTIME_AWS_SESSION_CLOCK_SKEW_MS)
}

/// Whether the call is OneUptime's own (`isOneUptimeAwsSession`).
pub fn is_oneuptime_aws_session(
    caller: &AwsCallerSession,
    remembered: Option<&OneUptimeAwsSessionKey>,
    called_at: Option<DateTime<Utc>>,
) -> bool {
    let Some(remembered) = remembered else {
        return false;
    };
    if !could_be_oneuptime_aws_session(caller) {
        return false;
    }
    if remembered.purpose != AwsRolePurpose::CloudConnect {
        return false;
    }
    if !is_within_oneuptime_aws_session(called_at, remembered) {
        return false;
    }
    let Some(session) = parse_assumed_role_arn(&caller.arn) else {
        return false;
    };
    let Some(role) = parse_role_arn(&remembered.role_arn) else {
        return false;
    };
    if remembered.connection_id.is_empty() {
        return false;
    }
    if session.session_name != role_session_name(&remembered.connection_id) {
        return false;
    }
    if !is_same_role(
        &session.partition,
        &session.account_id,
        &session.role_name,
        &role.partition,
        &role.account_id,
        &role.role_name,
    ) {
        return false;
    }
    if !caller.account_id.is_empty() && caller.account_id != session.account_id {
        return false;
    }
    if !caller.principal_id.is_empty()
        && !caller
            .principal_id
            .ends_with(&format!(":{}", session.session_name))
    {
        return false;
    }
    if !caller.issuer_arn.is_empty() {
        let Some(issuer) = parse_role_arn(&caller.issuer_arn) else {
            return false;
        };
        if !is_same_role(
            &issuer.partition,
            &issuer.account_id,
            &issuer.role_name,
            &role.partition,
            &role.account_id,
            &role.role_name,
        ) {
            return false;
        }
    }
    true
}

/// The full shared-cache key matching Node's `GlobalCache.formatKey(NAMESPACE, keyOf(...))`.
pub fn session_cache_key(project_id: &str, access_key_id: &str) -> String {
    format!(
        "{ONEUPTIME_AWS_SESSION_NAMESPACE}-{}:{access_key_id}",
        project_id.to_lowercase()
    )
}

fn read_json_ms(value: Option<&Value>) -> Option<i64> {
    let number = value?.as_number()?;
    if let Some(int) = number.as_i64() {
        return Some(int);
    }
    let float = number.as_f64()?;
    if !float.is_finite() || float.fract() != 0.0 {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    Some(float as i64)
}

/// Parses a cached JSON string back into a [`OneUptimeAwsSessionKey`], rejecting anything this
/// module did not write (`readRemembered`).
pub(crate) fn read_remembered(value: &str) -> Option<OneUptimeAwsSessionKey> {
    let parsed: Value = serde_json::from_str(value).ok()?;
    let object = parsed.as_object()?;
    let connection_id = object.get("connectionId")?.as_str()?;
    let role_arn = object.get("roleArn")?.as_str()?;
    let purpose_raw = object.get("purpose")?.as_str()?;
    let issued_at_ms = read_json_ms(object.get("issuedAtMs"))?;
    let expires_at_ms = read_json_ms(object.get("expiresAtMs"))?;

    let purpose = match purpose_raw {
        "cloud-connect" => AwsRolePurpose::CloudConnect,
        "amazon-ses" => AwsRolePurpose::AmazonSes,
        _ => return None,
    };

    if connection_id.is_empty()
        || parse_role_arn(role_arn).is_none()
        || expires_at_ms <= issued_at_ms
    {
        return None;
    }

    Some(OneUptimeAwsSessionKey {
        connection_id: connection_id.to_string(),
        role_arn: role_arn.to_string(),
        purpose,
        issued_at_ms,
        expires_at_ms,
    })
}

/// Remembers the ID of a temporary key AWS handed OneUptime when signing in to a connection's
/// role — never the secret or session token — until two hours after its session ends
/// (`OneUptimeAwsSessions.remember`). Never fails: cache errors are logged at debug level.
pub async fn remember(cache: &dyn CacheBackend, data: RememberAwsSession<'_>, now: DateTime<Utc>) {
    let access_key_id = js::trim(data.access_key_id);
    let role_arn = js::trim(data.role_arn);
    if access_key_id.is_empty()
        || data.project_id.is_empty()
        || data.connection_id.is_empty()
        || parse_role_arn(role_arn).is_none()
        || data.expires_at_ms <= data.issued_at_ms
    {
        return;
    }

    let expires_at_ms = data.expires_at_ms.min(
        data.issued_at_ms
            .saturating_add(ONEUPTIME_AWS_SESSION_LONGEST_MS),
    );
    let remembered = OneUptimeAwsSessionKey {
        connection_id: data.connection_id.to_string(),
        role_arn: role_arn.to_string(),
        purpose: data.purpose,
        issued_at_ms: data.issued_at_ms,
        expires_at_ms,
    };
    let kept_ms = (expires_at_ms.saturating_sub(now.timestamp_millis())).max(0)
        + ONEUPTIME_AWS_SESSION_KEPT_AFTER_EXPIRY_MS;
    let expires_in_seconds = u64::try_from((kept_ms.saturating_add(999)) / 1000)
        .unwrap_or(1)
        .max(1);

    let Ok(payload) = serde_json::to_string(&remembered) else {
        return;
    };
    let key = session_cache_key(data.project_id, access_key_id);
    if let Err(error) = cache
        .set(&key, payload, Duration::from_secs(expires_in_seconds))
        .await
    {
        tracing::debug!(
            "Cloud connections: the shared cache could not keep connection {}'s session key, so its calls are not told as OneUptime's own ({error}).",
            data.connection_id
        );
    }
}

/// Recalls what OneUptime remembers of `access_key_ids` for `project_id`
/// (`OneUptimeAwsSessions.recall`). Returns an empty map if the cache cannot be reached.
pub async fn recall(
    cache: &dyn CacheBackend,
    project_id: &str,
    access_key_ids: &[&str],
) -> HashMap<String, OneUptimeAwsSessionKey> {
    let mut remembered = HashMap::new();
    if project_id.is_empty() {
        return remembered;
    }

    let mut seen = HashSet::new();
    let mut keys: Vec<String> = Vec::new();
    for raw in access_key_ids {
        let trimmed = js::trim(raw);
        if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
            keys.push(trimmed.to_string());
        }
    }
    if keys.is_empty() {
        return remembered;
    }

    for batch in keys.chunks(RECALL_BATCH) {
        let full_keys: Vec<String> = batch
            .iter()
            .map(|key| session_cache_key(project_id, key))
            .collect();
        let values: Result<Vec<Option<String>>, _> = if let Some(valkey) = cache.as_valkey() {
            valkey.get_many(&full_keys).await
        } else {
            let mut out = Vec::with_capacity(full_keys.len());
            let mut err = None;
            for full_key in &full_keys {
                match cache.get(full_key).await {
                    Ok(val) => out.push(val),
                    Err(error) => {
                        err = Some(error);
                        break;
                    }
                }
            }
            match err {
                Some(error) => Err(error),
                None => Ok(out),
            }
        };
        let values = match values {
            Ok(values) => values,
            Err(error) => {
                tracing::debug!(
                    "Cloud connections: the shared cache could not be asked which calls were OneUptime's own in project {project_id}, so none is ({error})."
                );
                return HashMap::new();
            }
        };

        for (key, value) in batch.iter().zip(values) {
            if let Some(parsed) = value.as_deref().and_then(read_remembered) {
                remembered.insert(key.clone(), parsed);
            }
        }
    }

    remembered
}

/// Finds which changes in `changes` were made in OneUptime's own AWS sessions, returning a map
/// from each matching change's slice index to its [`OneUptimeAwsSessionKey`]
/// (`OneUptimeAwsSessions.findOwnChanges`).
pub async fn find_own_changes(
    cache: Option<&dyn CacheBackend>,
    project_id: &str,
    changes: &[&CloudChange],
) -> HashMap<usize, OneUptimeAwsSessionKey> {
    let mut own = HashMap::new();
    let Some(cache) = cache else {
        return own;
    };

    let candidates: Vec<(usize, &CloudChange, &AwsCallerSession)> = changes
        .iter()
        .enumerate()
        .filter_map(|(index, change)| {
            if change.kind != ChangeKind::Change {
                return None;
            }
            let session = change.actor_session.as_ref()?;
            could_be_oneuptime_aws_session(session).then_some((index, *change, session))
        })
        .collect();

    if candidates.is_empty() {
        return own;
    }

    let key_ids: Vec<&str> = candidates
        .iter()
        .map(|(_, _, session)| session.access_key_id.as_str())
        .collect();
    let remembered = recall(cache, project_id, &key_ids).await;

    for (index, change, session) in candidates {
        if let Some(key) = remembered.get(&session.access_key_id) {
            if is_oneuptime_aws_session(session, Some(key), Some(change.time)) {
                own.insert(index, key.clone());
            }
        }
    }

    own
}

/// Marks CloudTrail security events OneUptime's own sessions made (`OneUptimeAwsSessions.markSecurityEvents`):
/// strips any caller-supplied `oneuptime.actor*` keys from EVERY event first, then stamps
/// `oneuptime.actor = "oneuptime"`, `oneuptime.actor.cloud_connection_id`, and prepends
/// `"OneUptime's own read/change/call: "` (cut to [`MAX_EVENT_MESSAGE_LENGTH`]) on verified
/// sessions. Returns how many events were marked. Never fails.
pub async fn mark_security_events(
    cache: Option<&dyn CacheBackend>,
    project_id: &str,
    events: &mut [NormalizedEvent],
) -> usize {
    let mut candidate_indices: Vec<(usize, AwsCallerSession)> = Vec::new();

    for (index, event) in events.iter_mut().enumerate() {
        for key in ONEUPTIME_ACTOR_ATTRIBUTES {
            event.attributes.remove(key);
        }

        let is_cloudtrail = event
            .attributes
            .get(SECURITY_LOG_FORMAT_ATTRIBUTE)
            .and_then(Value::as_str)
            == Some(SecurityLogFormat::AwsCloudTrail.as_str());
        if !is_cloudtrail {
            continue;
        }

        let caller = read_aws_caller_session_of_attributes(&event.attributes);
        if could_be_oneuptime_aws_session(&caller) {
            candidate_indices.push((index, caller));
        }
    }

    let Some(cache) = cache else {
        return 0;
    };
    if candidate_indices.is_empty() {
        return 0;
    }

    let key_ids: Vec<&str> = candidate_indices
        .iter()
        .map(|(_, caller)| caller.access_key_id.as_str())
        .collect();
    let remembered = recall(cache, project_id, &key_ids).await;
    let mut marked = 0;

    for (index, caller) in candidate_indices {
        let Some(key) = remembered.get(&caller.access_key_id) else {
            continue;
        };
        let event = &mut events[index];
        // When the call was made, as the record says: not when it was read, or stored.
        let called_at = read_call_time(event.attributes.get("eventTime"));
        if !is_oneuptime_aws_session(&caller, Some(key), called_at) {
            continue;
        }
        event.attributes.insert(
            ONEUPTIME_ACTOR_ATTRIBUTE.to_string(),
            Value::String(ONEUPTIME_ACTOR_VALUE.to_string()),
        );
        event.attributes.insert(
            ONEUPTIME_ACTOR_CONNECTION_ATTRIBUTE.to_string(),
            Value::String(key.connection_id.clone()),
        );
        let prefix = describe_own_call(&event.attributes);
        event.message = cut_text(
            &format!("{prefix}: {}", event.message),
            MAX_EVENT_MESSAGE_LENGTH,
        );
        marked += 1;
    }

    marked
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use ou_cache::{CacheError, LocalCacheBackend};
    use parking_lot::Mutex;
    use serde_json::json;

    const PROJECT_ID: &str = "11111111-1111-4111-8111-111111111111";
    const OTHER_PROJECT_ID: &str = "22222222-2222-4222-8222-222222222222";
    const CONNECTION_ID: &str = "33333333-3333-4333-8333-333333333333";
    const OTHER_CONNECTION_ID: &str = "44444444-4444-4444-8444-444444444444";
    const ACCOUNT_ID: &str = "123456789012";
    const ROLE_NAME: &str = "OneUptimeReadOnly";
    const ROLE_ARN: &str = "arn:aws:iam::123456789012:role/OneUptimeReadOnly";
    const SESSION_KEY: &str = "ASIA2ONEUPTIMESESS01";

    fn dt(rfc3339: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(rfc3339)
            .map(|t| t.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn issued_ms() -> i64 {
        dt("2026-11-20T10:00:00Z").timestamp_millis()
    }

    fn expires_ms() -> i64 {
        dt("2026-11-20T11:00:00Z").timestamp_millis()
    }

    fn called_at() -> DateTime<Utc> {
        dt("2026-11-20T10:01:14Z")
    }

    fn remembered_key() -> OneUptimeAwsSessionKey {
        OneUptimeAwsSessionKey {
            connection_id: CONNECTION_ID.to_string(),
            role_arn: ROLE_ARN.to_string(),
            purpose: AwsRolePurpose::CloudConnect,
            issued_at_ms: issued_ms(),
            expires_at_ms: expires_ms(),
        }
    }

    fn own_session_name() -> String {
        role_session_name(CONNECTION_ID)
    }

    fn own_record() -> Map<String, Value> {
        let session = own_session_name();
        json!({
            "eventID": "evt-own-1",
            "userIdentity": {
                "type": "AssumedRole",
                "arn": format!("arn:aws:sts::{ACCOUNT_ID}:assumed-role/{ROLE_NAME}/{session}"),
                "accountId": ACCOUNT_ID,
                "principalId": format!("AROA2ONEUPTIMEROLE01:{session}"),
                "accessKeyId": SESSION_KEY,
                "sessionContext": {
                    "sessionIssuer": {
                        "type": "Role",
                        "arn": ROLE_ARN,
                    }
                }
            }
        })
        .as_object()
        .cloned()
        .unwrap_or_default()
    }

    fn own_caller() -> AwsCallerSession {
        read_aws_caller_session_of_record(&own_record())
    }

    #[derive(Default)]
    struct RecordingCache {
        inner: Mutex<HashMap<String, (String, Duration)>>,
        get_calls: Mutex<usize>,
        failing: Mutex<bool>,
    }

    #[async_trait]
    impl CacheBackend for RecordingCache {
        async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
            *self.get_calls.lock() += 1;
            if *self.failing.lock() {
                return Err(CacheError::Backend("down".to_string()));
            }
            Ok(self.inner.lock().get(key).map(|(v, _)| v.clone()))
        }

        async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
            if *self.failing.lock() {
                return Err(CacheError::Backend("down".to_string()));
            }
            self.inner.lock().insert(key.to_string(), (value, ttl));
            Ok(())
        }

        async fn delete(&self, key: &str) -> Result<(), CacheError> {
            self.inner.lock().remove(key);
            Ok(())
        }
    }

    #[test]
    fn parses_assumed_role_and_role_arns() {
        assert_eq!(
            parse_assumed_role_arn(
                "arn:aws-us-gov:sts::123456789012:assumed-role/Reader/OneUptime-abc"
            ),
            Some(AssumedRoleArn {
                partition: "aws-us-gov".to_string(),
                account_id: "123456789012".to_string(),
                role_name: "Reader".to_string(),
                session_name: "OneUptime-abc".to_string(),
            })
        );
        assert_eq!(
            parse_assumed_role_arn("arn:aws:iam::123456789012:user/alice"),
            None
        );
        assert_eq!(
            parse_assumed_role_arn("arn:aws:sts::123456789012:assumed-role/Reader/s/extra"),
            None
        );
        assert_eq!(
            parse_role_arn("arn:aws:iam::123456789012:role/service-role/data/Reader"),
            Some(RoleArn {
                partition: "aws".to_string(),
                account_id: "123456789012".to_string(),
                role_name: "Reader".to_string(),
            })
        );
        assert_eq!(parse_role_arn("arn:aws:iam::123456789012:role/"), None);
        assert_eq!(parse_role_arn("arn:aws:iam::12345:role/Reader"), None);
    }

    #[test]
    fn reads_every_caller_session_field_from_cloudtrail_record() {
        let session = own_session_name();
        let caller = own_caller();
        assert_eq!(caller.kind, "AssumedRole");
        assert_eq!(
            caller.arn,
            format!("arn:aws:sts::{ACCOUNT_ID}:assumed-role/{ROLE_NAME}/{session}")
        );
        assert_eq!(caller.account_id, ACCOUNT_ID);
        assert_eq!(
            caller.principal_id,
            format!("AROA2ONEUPTIMEROLE01:{session}")
        );
        assert_eq!(caller.access_key_id, SESSION_KEY);
        assert_eq!(caller.issuer_arn, ROLE_ARN);
        assert!(caller.source_identity.is_empty());
        assert!(caller.invoked_by.is_empty());
        assert!(caller.on_behalf_of.is_empty());
        assert!(caller.web_identity_provider.is_empty());

        let empty = read_aws_caller_session_of_record(&Map::new());
        assert!(empty.kind.is_empty());
        assert!(empty.arn.is_empty());
        assert!(empty.access_key_id.is_empty());
    }

    #[test]
    fn recognizes_own_session_and_rejects_every_mismatch() {
        let own = own_caller();
        let rem = remembered_key();
        let at = Some(called_at());

        assert!(is_oneuptime_aws_session(&own, Some(&rem), at));

        // Case-insensitive role name match.
        let mut lower_role = rem.clone();
        lower_role.role_arn = ROLE_ARN.to_lowercase();
        assert!(is_oneuptime_aws_session(&own, Some(&lower_role), at));

        // Missing remembered key.
        assert!(!is_oneuptime_aws_session(&own, None, at));

        // Wrong purpose (Amazon SES).
        let mut ses = rem.clone();
        ses.purpose = AwsRolePurpose::AmazonSes;
        assert!(!is_oneuptime_aws_session(&own, Some(&ses), at));

        // Wrong connection ID.
        let mut other_conn = rem.clone();
        other_conn.connection_id = OTHER_CONNECTION_ID.to_string();
        assert!(!is_oneuptime_aws_session(&own, Some(&other_conn), at));

        // Wrong role ARN.
        let mut other_role = rem.clone();
        other_role.role_arn = format!("arn:aws:iam::{ACCOUNT_ID}:role/AnotherRole");
        assert!(!is_oneuptime_aws_session(&own, Some(&other_role), at));

        // Disqualifying caller fields.
        for bad in [
            AwsCallerSession {
                access_key_id: String::new(),
                ..own.clone()
            },
            AwsCallerSession {
                kind: "IAMUser".to_string(),
                ..own.clone()
            },
            AwsCallerSession {
                source_identity: "alice@example.com".to_string(),
                ..own.clone()
            },
            AwsCallerSession {
                invoked_by: "cloudformation.amazonaws.com".to_string(),
                ..own.clone()
            },
            AwsCallerSession {
                on_behalf_of: "a1b2c3d4".to_string(),
                ..own.clone()
            },
            AwsCallerSession {
                web_identity_provider: "accounts.google.com".to_string(),
                ..own.clone()
            },
            AwsCallerSession {
                arn: ROLE_ARN.to_string(),
                ..own.clone()
            },
            AwsCallerSession {
                arn: format!("arn:aws:sts::{ACCOUNT_ID}:assumed-role/{ROLE_NAME}/temp-admin"),
                ..own.clone()
            },
            AwsCallerSession {
                arn: format!(
                    "arn:aws:sts::999988887777:assumed-role/{ROLE_NAME}/{}",
                    own_session_name()
                ),
                ..own.clone()
            },
            AwsCallerSession {
                principal_id: "AROAX:temp-admin".to_string(),
                ..own.clone()
            },
            AwsCallerSession {
                issuer_arn: format!("arn:aws:iam::{ACCOUNT_ID}:role/AnotherRole"),
                ..own.clone()
            },
            AwsCallerSession {
                issuer_arn: "not an arn".to_string(),
                ..own.clone()
            },
            AwsCallerSession {
                account_id: "999988887777".to_string(),
                ..own.clone()
            },
        ] {
            assert!(!is_oneuptime_aws_session(&bad, Some(&rem), at), "{bad:?}");
        }

        // Optional fields omitted do not disqualify.
        let minimal = AwsCallerSession {
            principal_id: String::new(),
            issuer_arn: String::new(),
            account_id: String::new(),
            ..own
        };
        assert!(is_oneuptime_aws_session(&minimal, Some(&rem), at));
    }

    #[test]
    fn enforces_session_life_with_five_minute_clock_skew() {
        let own = own_caller();
        let rem = remembered_key();

        for ms in [
            issued_ms(),
            expires_ms(),
            issued_ms() - ONEUPTIME_AWS_SESSION_CLOCK_SKEW_MS,
            expires_ms() + ONEUPTIME_AWS_SESSION_CLOCK_SKEW_MS,
        ] {
            let at = DateTime::from_timestamp_millis(ms);
            assert!(is_oneuptime_aws_session(&own, Some(&rem), at));
        }

        for ms in [
            issued_ms() - ONEUPTIME_AWS_SESSION_CLOCK_SKEW_MS - 1,
            expires_ms() + ONEUPTIME_AWS_SESSION_CLOCK_SKEW_MS + 1,
            expires_ms() + ONEUPTIME_AWS_SESSION_KEPT_AFTER_EXPIRY_MS,
        ] {
            let at = DateTime::from_timestamp_millis(ms);
            assert!(!is_oneuptime_aws_session(&own, Some(&rem), at));
        }

        assert!(!is_oneuptime_aws_session(&own, Some(&rem), None));
    }

    #[tokio::test]
    async fn remembers_recalls_caps_ttl_and_rejects_corrupt_values(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let cache = RecordingCache::default();
        let now = DateTime::from_timestamp_millis(issued_ms()).unwrap_or_default();

        remember(
            &cache,
            RememberAwsSession {
                project_id: PROJECT_ID,
                connection_id: CONNECTION_ID,
                role_arn: ROLE_ARN,
                purpose: AwsRolePurpose::CloudConnect,
                access_key_id: SESSION_KEY,
                issued_at_ms: issued_ms(),
                expires_at_ms: expires_ms(),
            },
            now,
        )
        .await;

        let expected_key = format!("oneuptime-aws-session-{PROJECT_ID}:{SESSION_KEY}");
        let (json_str, ttl) = cache
            .inner
            .lock()
            .get(&expected_key)
            .cloned()
            .ok_or("expected key stored")?;
        assert_eq!(ttl, Duration::from_secs(3 * 3600));
        assert_eq!(
            serde_json::from_str::<Value>(&json_str)?,
            json!({
                "connectionId": CONNECTION_ID,
                "roleArn": ROLE_ARN,
                "purpose": "cloud-connect",
                "issuedAtMs": issued_ms(),
                "expiresAtMs": expires_ms(),
            })
        );

        let recalled = recall(&cache, PROJECT_ID, &[SESSION_KEY, "ASIA2OTHER00000001"]).await;
        assert_eq!(recalled.len(), 1);
        assert_eq!(recalled.get(SESSION_KEY), Some(&remembered_key()));

        // Another project never recalls it.
        assert!(recall(&cache, OTHER_PROJECT_ID, &[SESSION_KEY])
            .await
            .is_empty());

        // Capped at AWS longest (12h) + 2h kept.
        let far_future = dt("2099-01-01T00:00:00Z").timestamp_millis();
        remember(
            &cache,
            RememberAwsSession {
                project_id: PROJECT_ID,
                connection_id: CONNECTION_ID,
                role_arn: ROLE_ARN,
                purpose: AwsRolePurpose::CloudConnect,
                access_key_id: "ASIA2LONGKEY00000001",
                issued_at_ms: issued_ms(),
                expires_at_ms: far_future,
            },
            now,
        )
        .await;
        let long_key = format!("oneuptime-aws-session-{PROJECT_ID}:ASIA2LONGKEY00000001");
        let (payload, ttl) = cache
            .inner
            .lock()
            .get(&long_key)
            .cloned()
            .ok_or("expected capped key stored")?;
        assert_eq!(ttl, Duration::from_secs(14 * 3600));
        assert_eq!(
            read_remembered(&payload).map(|k| k.expires_at_ms),
            Some(issued_ms() + ONEUPTIME_AWS_SESSION_LONGEST_MS)
        );

        // Invalid inputs store nothing.
        let invalid_cache = RecordingCache::default();
        for bad in [
            RememberAwsSession {
                project_id: PROJECT_ID,
                connection_id: CONNECTION_ID,
                role_arn: ROLE_ARN,
                purpose: AwsRolePurpose::CloudConnect,
                access_key_id: " ",
                issued_at_ms: issued_ms(),
                expires_at_ms: expires_ms(),
            },
            RememberAwsSession {
                project_id: "",
                connection_id: CONNECTION_ID,
                role_arn: ROLE_ARN,
                purpose: AwsRolePurpose::CloudConnect,
                access_key_id: SESSION_KEY,
                issued_at_ms: issued_ms(),
                expires_at_ms: expires_ms(),
            },
            RememberAwsSession {
                project_id: PROJECT_ID,
                connection_id: "",
                role_arn: ROLE_ARN,
                purpose: AwsRolePurpose::CloudConnect,
                access_key_id: SESSION_KEY,
                issued_at_ms: issued_ms(),
                expires_at_ms: expires_ms(),
            },
            RememberAwsSession {
                project_id: PROJECT_ID,
                connection_id: CONNECTION_ID,
                role_arn: "OneUptimeReadOnly",
                purpose: AwsRolePurpose::CloudConnect,
                access_key_id: SESSION_KEY,
                issued_at_ms: issued_ms(),
                expires_at_ms: expires_ms(),
            },
            RememberAwsSession {
                project_id: PROJECT_ID,
                connection_id: CONNECTION_ID,
                role_arn: ROLE_ARN,
                purpose: AwsRolePurpose::CloudConnect,
                access_key_id: SESSION_KEY,
                issued_at_ms: issued_ms(),
                expires_at_ms: issued_ms(),
            },
        ] {
            remember(&invalid_cache, bad, now).await;
        }
        assert!(invalid_cache.inner.lock().is_empty());

        // Corrupt values are rejected.
        for bad in [
            "yes",
            "[]",
            r#"{"connectionId":"x"}"#,
            r#"{"connectionId":"","roleArn":"arn:aws:iam::123456789012:role/R","purpose":"cloud-connect","issuedAtMs":1,"expiresAtMs":2}"#,
            r#"{"connectionId":"x","roleArn":"bad","purpose":"cloud-connect","issuedAtMs":1,"expiresAtMs":2}"#,
            r#"{"connectionId":"x","roleArn":"arn:aws:iam::123456789012:role/R","purpose":"other","issuedAtMs":1,"expiresAtMs":2}"#,
            r#"{"connectionId":"x","roleArn":"arn:aws:iam::123456789012:role/R","purpose":"cloud-connect","issuedAtMs":10,"expiresAtMs":10}"#,
        ] {
            assert!(read_remembered(bad).is_none(), "{bad}");
        }

        // Duplicate keys are asked of the cache only once.
        let dedup_cache = RecordingCache::default();
        let keys: Vec<String> = (0..600).map(|i| format!("ASIA2KEY{i:012}")).collect();
        let dup_refs: Vec<&str> = keys.iter().chain(keys.iter()).map(String::as_str).collect();
        let _ = recall(&dedup_cache, PROJECT_ID, &dup_refs).await;
        assert_eq!(*dedup_cache.get_calls.lock(), 600);

        // Cache errors never fail remember or recall.
        *cache.failing.lock() = true;
        remember(
            &cache,
            RememberAwsSession {
                project_id: PROJECT_ID,
                connection_id: CONNECTION_ID,
                role_arn: ROLE_ARN,
                purpose: AwsRolePurpose::CloudConnect,
                access_key_id: SESSION_KEY,
                issued_at_ms: issued_ms(),
                expires_at_ms: expires_ms(),
            },
            now,
        )
        .await;
        assert!(recall(&cache, PROJECT_ID, &[SESSION_KEY]).await.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn find_own_changes_skips_health_and_non_candidates() {
        let cache = LocalCacheBackend::new(100);
        let now = DateTime::from_timestamp_millis(issued_ms()).unwrap_or_default();
        remember(
            &cache,
            RememberAwsSession {
                project_id: PROJECT_ID,
                connection_id: CONNECTION_ID,
                role_arn: ROLE_ARN,
                purpose: AwsRolePurpose::CloudConnect,
                access_key_id: SESSION_KEY,
                issued_at_ms: issued_ms(),
                expires_at_ms: expires_ms(),
            },
            now,
        )
        .await;

        let make_change =
            |kind: ChangeKind, session: Option<AwsCallerSession>, at: DateTime<Utc>| CloudChange {
                kind,
                provider: "aws".to_string(),
                account_id: ACCOUNT_ID.to_string(),
                region: "us-east-1".to_string(),
                time: at,
                event_id: "evt".to_string(),
                operation: "rds:ModifyDBSnapshotAttribute".to_string(),
                actor: own_session_name(),
                actor_identity: Some(own_caller().arn),
                actor_session: session,
                grants_access: None,
                changes_posture: None,
                removes_protection: None,
                resources: Vec::new(),
                failed: false,
                title: None,
                description: None,
            };

        let own = make_change(ChangeKind::Change, Some(own_caller()), called_at());
        let late = make_change(
            ChangeKind::Change,
            Some(own_caller()),
            DateTime::from_timestamp_millis(expires_ms() + 3600 * 1000).unwrap_or_default(),
        );
        let impersonated = make_change(
            ChangeKind::Change,
            Some(AwsCallerSession {
                access_key_id: "ASIA2NOTONEUPTIMES01".to_string(),
                ..own_caller()
            }),
            called_at(),
        );
        let health = make_change(ChangeKind::Health, Some(own_caller()), called_at());
        let unsaid = make_change(ChangeKind::Change, None, called_at());

        let slice = [&own, &late, &impersonated, &health, &unsaid];
        let found = find_own_changes(Some(&cache), PROJECT_ID, &slice).await;
        assert_eq!(found.len(), 1);
        assert_eq!(found.get(&0), Some(&remembered_key()));

        // A batch with only a health event asks the cache nothing.
        let rec = RecordingCache::default();
        let found_health = find_own_changes(Some(&rec), PROJECT_ID, &[&health]).await;
        assert!(found_health.is_empty());
        assert_eq!(*rec.get_calls.lock(), 0);
    }

    #[tokio::test]
    async fn mark_security_events_strips_spoofed_actor_and_marks_verified_own_sessions() {
        let cache = LocalCacheBackend::new(100);
        let now = dt("2026-11-20T10:00:05Z");
        remember(
            &cache,
            RememberAwsSession {
                project_id: PROJECT_ID,
                connection_id: CONNECTION_ID,
                role_arn: ROLE_ARN,
                purpose: AwsRolePurpose::CloudConnect,
                access_key_id: SESSION_KEY,
                issued_at_ms: issued_ms(),
                expires_at_ms: expires_ms(),
            },
            now,
        )
        .await;

        let mut own_change = NormalizedEvent {
            message: "OneUptime called ModifyDBSnapshotAttribute on rds.amazonaws.com".to_string(),
            ..NormalizedEvent::default()
        };
        own_change.attributes.insert(
            SECURITY_LOG_FORMAT_ATTRIBUTE.to_string(),
            Value::from(SecurityLogFormat::AwsCloudTrail.as_str()),
        );
        own_change
            .attributes
            .insert("eventTime".to_string(), Value::from("2026-11-20T10:01:14Z"));
        own_change
            .attributes
            .insert("readOnly".to_string(), Value::from("false"));
        own_change
            .attributes
            .insert("userIdentity.type".to_string(), Value::from("AssumedRole"));
        own_change.attributes.insert(
            "userIdentity.arn".to_string(),
            Value::from(own_caller().arn),
        );
        own_change.attributes.insert(
            "userIdentity.accountId".to_string(),
            Value::from(ACCOUNT_ID),
        );
        own_change.attributes.insert(
            "userIdentity.principalId".to_string(),
            Value::from(format!("AROAX:{}", own_session_name())),
        );
        own_change.attributes.insert(
            "userIdentity.accessKeyId".to_string(),
            Value::from(SESSION_KEY),
        );
        own_change.attributes.insert(
            "userIdentity.sessionContext.sessionIssuer.arn".to_string(),
            Value::from(ROLE_ARN),
        );

        let mut spoofed = NormalizedEvent {
            message: "alice called DeleteBucket on s3.amazonaws.com".to_string(),
            ..NormalizedEvent::default()
        };
        spoofed.attributes.insert(
            ONEUPTIME_ACTOR_ATTRIBUTE.to_string(),
            Value::from(ONEUPTIME_ACTOR_VALUE),
        );
        spoofed.attributes.insert(
            ONEUPTIME_ACTOR_CONNECTION_ATTRIBUTE.to_string(),
            Value::from(CONNECTION_ID),
        );

        let mut events = vec![own_change, spoofed];
        let marked = mark_security_events(Some(&cache), PROJECT_ID, &mut events).await;
        assert_eq!(marked, 1);
        assert_eq!(
            events[0].attributes.get(ONEUPTIME_ACTOR_ATTRIBUTE),
            Some(&Value::from(ONEUPTIME_ACTOR_VALUE))
        );
        assert_eq!(
            events[0]
                .attributes
                .get(ONEUPTIME_ACTOR_CONNECTION_ATTRIBUTE),
            Some(&Value::from(CONNECTION_ID))
        );
        assert_eq!(
            events[0].message,
            "OneUptime's own change: OneUptime called ModifyDBSnapshotAttribute on rds.amazonaws.com"
        );
        // Spoofed attributes were stripped even from non-CloudTrail events.
        assert!(!events[1].attributes.contains_key(ONEUPTIME_ACTOR_ATTRIBUTE));
        assert!(!events[1]
            .attributes
            .contains_key(ONEUPTIME_ACTOR_CONNECTION_ATTRIBUTE));
    }
}
