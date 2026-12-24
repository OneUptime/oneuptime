//! What a device says of its chassis (ENTITY-MIB), and the walk of any part of its tree.

use super::value_text::format_walk_row;
use super::*;

/// The columns of `entPhysicalTable` that say what a chassis is.
pub(super) const ENT_PHYSICAL_WALK_COLUMNS: [&str; 7] = [
    "1.3.6.1.2.1.47.1.1.1.1.5",  // entPhysicalClass
    "1.3.6.1.2.1.47.1.1.1.1.8",  // entPhysicalHardwareRev
    "1.3.6.1.2.1.47.1.1.1.1.9",  // entPhysicalFirmwareRev
    "1.3.6.1.2.1.47.1.1.1.1.10", // entPhysicalSoftwareRev
    "1.3.6.1.2.1.47.1.1.1.1.11", // entPhysicalSerialNum
    "1.3.6.1.2.1.47.1.1.1.1.12", // entPhysicalMfgName
    "1.3.6.1.2.1.47.1.1.1.1.13", // entPhysicalModelName
];

/// `entPhysicalClass` of a chassis.
pub(super) const ENT_PHYSICAL_CLASS_CHASSIS: u32 = 3;

#[derive(Debug, Default, Clone)]
pub(super) struct EntPhysicalRow {
    class: Option<u32>,
    hw_rev: Option<String>,
    fw_rev: Option<String>,
    sw_rev: Option<String>,
    serial: Option<String>,
    mfg: Option<String>,
    model: Option<String>,
}

pub(super) fn parse_ent_physical_rows(varbinds: &[SnmpVarbind]) -> BTreeMap<u32, EntPhysicalRow> {
    let mut rows: BTreeMap<u32, EntPhysicalRow> = BTreeMap::new();
    for vb in varbinds {
        let Some((prefix, idx_str)) = vb.oid.rsplit_once('.') else {
            continue;
        };
        let Ok(idx) = idx_str.parse::<u32>() else {
            continue;
        };
        let row = rows.entry(idx).or_default();
        let text = || {
            let s = vb.value.to_display_string();
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_string())
        };
        match prefix {
            "1.3.6.1.2.1.47.1.1.1.1.5" => row.class = vb.value.as_u64().map(|v| v as u32),
            "1.3.6.1.2.1.47.1.1.1.1.8" => row.hw_rev = text(),
            "1.3.6.1.2.1.47.1.1.1.1.9" => row.fw_rev = text(),
            "1.3.6.1.2.1.47.1.1.1.1.10" => row.sw_rev = text(),
            "1.3.6.1.2.1.47.1.1.1.1.11" => row.serial = text(),
            "1.3.6.1.2.1.47.1.1.1.1.12" => row.mfg = text(),
            "1.3.6.1.2.1.47.1.1.1.1.13" => row.model = text(),
            _ => {}
        }
    }
    rows
}

/// What `entPhysicalTable` says of the device, by the names of the report's `entityInfo`: its
/// chassis, or else its first part that has a serial number (`pickEntityInfo`). In a stack that
/// is the first switch, not the stack itself, which has nothing to say.
pub(super) fn parse_chassis_entity_info(varbinds: &[SnmpVarbind]) -> Map<String, Value> {
    let mut rows = parse_ent_physical_rows(varbinds);
    let chassis = rows
        .iter()
        .find(|(_, row)| row.class == Some(ENT_PHYSICAL_CLASS_CHASSIS))
        .or_else(|| rows.iter().find(|(_, row)| row.serial.is_some()))
        .map(|(index, _)| *index);
    let Some(chassis) = chassis.and_then(|index| rows.remove(&index)) else {
        return Map::new();
    };
    [
        ("manufacturer", chassis.mfg),
        ("model", chassis.model),
        ("serialNumber", chassis.serial),
        ("hardwareRevision", chassis.hw_rev),
        ("firmwareVersion", chassis.fw_rev),
        ("softwareVersion", chassis.sw_rev),
    ]
    .into_iter()
    .filter_map(|(field, value)| Some((field.to_string(), Value::String(value?))))
    .collect()
}

/// Request parameters for an on-demand SNMP walk diagnostic (`NetworkDeviceSnmpWalkRequest`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpWalkRequest {
    /// Root OID subtree to walk (e.g. `"1.3.6.1"`).
    pub root_oid: String,
    /// Optional continuation OID from a previous page.
    #[serde(default)]
    pub after_oid: Option<String>,
    /// Maximum rows to return in this page.
    #[serde(default = "default_walk_max_oids")]
    pub max_oids: usize,
    /// Total wall-clock budget for this walk in milliseconds.
    #[serde(default = "default_walk_time_budget_ms")]
    pub time_budget_in_ms: u64,
    /// Per-request UDP timeout in milliseconds.
    #[serde(default = "default_walk_request_timeout_ms")]
    pub request_timeout_in_ms: u64,
    /// GETBULK max-repetitions per request.
    #[serde(default = "default_walk_max_repetitions")]
    pub max_repetitions: u32,
    /// Polite delay between requests in milliseconds.
    #[serde(default = "default_walk_pause_ms")]
    pub pause_between_requests_in_ms: u64,
}

pub(super) fn default_walk_max_oids() -> usize {
    SNMP_WALK_DEFAULT_MAX_OIDS
}
pub(super) fn default_walk_time_budget_ms() -> u64 {
    SNMP_WALK_DEFAULT_TIME_BUDGET_MS
}
pub(super) fn default_walk_request_timeout_ms() -> u64 {
    SNMP_WALK_DEFAULT_REQUEST_TIMEOUT_MS
}
pub(super) fn default_walk_max_repetitions() -> u32 {
    SNMP_WALK_DEFAULT_MAX_REPETITIONS
}
pub(super) fn default_walk_pause_ms() -> u64 {
    SNMP_WALK_DEFAULT_PAUSE_MS
}

/// One OID row produced by [`walk_oid_tree`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpWalkRow {
    /// Dotted numeric OID.
    pub oid: String,
    /// SNMP data type.
    #[serde(rename = "type")]
    pub data_type: SnmpDataType,
    /// JSON scalar value (`Counter64` serialized as string to avoid JS 2^53 precision loss).
    pub value: Value,
    /// True when binary octet bytes were formatted as hex.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_hex: Option<bool>,
    /// True when the formatted value exceeded `SNMP_WALK_MAX_VALUE_LENGTH` and was truncated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_cut: Option<bool>,
}

/// Structured walk failure details matching `SnmpWalkFailure`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpWalkFailure {
    /// Failure kind (`"authentication"`, `"timeout"`, `"unreachable"`, `"agentError"`, `"configuration"`, `"unknown"`).
    pub kind: String,
    /// Optional SNMPv3 authentication reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authentication_reason: Option<String>,
    /// Raw failure message.
    pub message: String,
}

/// Result of an on-demand SNMP walk matching `NetworkDeviceDiagnosticSnmpWalkResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpWalkResult {
    /// Subtree root OID that was walked.
    pub root_oid: String,
    /// Continuation cursor if this walk resumed another.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after_oid: Option<String>,
    /// Rows read during this page.
    pub rows: Vec<SnmpWalkRow>,
    /// Stop reason (`"complete"`, `"oidLimit"`, `"timeLimit"`, `"failed"`).
    pub stop_reason: String,
    /// Where the next walk goes on, when more rows may remain: after the last OID read, or, when
    /// none was, where this walk went on from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_oid: Option<String>,
    /// Structured failure when `stop_reason == "failed"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<SnmpWalkFailure>,
    /// SNMP version string (`"1"`, `"2c"`, `"3"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snmp_version: Option<String>,
    /// Number of SNMP requests sent.
    pub request_count: u32,
    /// Total elapsed wall-clock milliseconds.
    pub duration_in_ms: u64,
}

struct SnmpWalkState {
    start: Instant,
    root_oid: String,
    after_oid: Option<String>,
    snmp_version: Option<String>,
    rows: Vec<SnmpWalkRow>,
    request_count: u32,
}

impl SnmpWalkState {
    fn finish(self, stop_reason: &str, failure: Option<SnmpWalkFailure>) -> SnmpWalkResult {
        let last_oid = self.rows.last().map(|row| row.oid.clone());
        let next_oid = last_oid.or_else(|| self.after_oid.clone());
        SnmpWalkResult {
            root_oid: self.root_oid,
            after_oid: self.after_oid,
            rows: self.rows,
            stop_reason: stop_reason.to_string(),
            next_oid: next_oid.filter(|_| stop_reason != "complete"),
            failure,
            snmp_version: self.snmp_version,
            request_count: self.request_count,
            duration_in_ms: self.start.elapsed().as_millis() as u64,
        }
    }

    fn fail(
        self,
        kind: &str,
        authentication_reason: Option<String>,
        message: String,
    ) -> SnmpWalkResult {
        self.finish(
            "failed",
            Some(SnmpWalkFailure {
                kind: kind.to_string(),
                authentication_reason,
                message,
            }),
        )
    }

    /// The end of a walk whose question got no answer that could be read.
    fn unanswered(self, (cause, is_timeout): (String, bool)) -> SnmpWalkResult {
        let (kind, reason) = classify_walk_exchange_error(&cause, is_timeout);
        self.fail(kind, reason, cause)
    }
}

/// The error-statuses by which a device says that the credentials may not read a part of its tree
/// (RFC 3416).
const NO_ACCESS: i64 = 6;
const AUTHORIZATION_ERROR: i64 = 16;

fn classify_walk_exchange_error(cause: &str, is_timeout: bool) -> (&'static str, Option<String>) {
    if is_timeout {
        return ("timeout", None);
    }
    if !is_non_retryable_snmp_error(cause) {
        return ("unreachable", None);
    }
    let reason = match USM_OBJECTIONS.iter().find(|(_, words, _)| *words == cause) {
        Some((.., reason)) => Some(*reason),
        None if cause.contains("HMAC verification failed") => Some("wrongDigest"),
        None if cause.contains("decryption failed") => Some("decryption"),
        None => None,
    };
    ("authentication", reason.map(str::to_string))
}

/// Walks an arbitrary OID subtree with bounded OID count, time budget, and cursor resumption.
pub async fn walk_oid_tree(config: &SnmpPollConfig, req: &SnmpWalkRequest) -> SnmpWalkResult {
    let root_oid = req.root_oid.trim().trim_start_matches('.').to_string();
    let after_oid = req
        .after_oid
        .as_deref()
        .map(|s| s.trim().trim_start_matches('.').to_string())
        .filter(|s| !s.is_empty());
    let mut state = SnmpWalkState {
        start: Instant::now(),
        root_oid: root_oid.clone(),
        after_oid: after_oid.clone(),
        snmp_version: Some(config.version_str().to_string()),
        rows: Vec::new(),
        request_count: 0,
    };

    if ber_encode_oid(&root_oid).is_err() {
        return state.fail(
            "configuration",
            None,
            format!("Invalid root OID '{}'", req.root_oid),
        );
    }

    let req_timeout = Duration::from_millis(req.request_timeout_in_ms.max(100));
    let target = match resolve_snmp_target(&config.hostname, config.port, req_timeout).await {
        Ok(addr) => addr,
        Err((cause, is_timeout)) => {
            return state.fail(
                if is_timeout { "timeout" } else { "unreachable" },
                None,
                cause,
            );
        }
    };

    let mut session = match SnmpSession::from_config(target, config) {
        Ok(s) => s,
        Err(cause) => return state.fail("configuration", None, cause),
    };
    // A walk is dozens of requests, and one lost datagram does not end it.
    session.retries = 1;

    let max_oids = req.max_oids.max(1);
    let budget = Duration::from_millis(req.time_budget_in_ms.max(100));
    let pause = Duration::from_millis(req.pause_between_requests_in_ms);
    let is_v1 = session.version == SnmpVersion::V1;
    let mut max_rep = i64::from(req.max_repetitions.max(1));
    let mut cursor = after_oid.unwrap_or_else(|| root_oid.clone());
    let mut is_at_end = false;

    while !is_at_end {
        // Read between two questions only: the last one gets its answer, however slow the device.
        if state.start.elapsed() >= budget {
            return state.finish("timeLimit", None);
        }
        if state.request_count > 0 && !pause.is_zero() {
            tokio::time::sleep(pause).await;
        }
        state.request_count = state.request_count.saturating_add(1);

        let room = i64::try_from(max_oids - state.rows.len()).unwrap_or(i64::MAX);
        let (pdu_tag, asked_for) = if is_v1 {
            (PDU_GET_NEXT_REQUEST, 0)
        } else {
            (PDU_GET_BULK_REQUEST, max_rep.min(room))
        };
        let from = std::slice::from_ref(&cursor);
        let answer = session.exchange(pdu_tag, 0, asked_for, from, req_timeout);
        let reply = match answer.await {
            Ok(reply) => reply,
            Err(failure) => return state.unanswered(failure),
        };

        match reply.error_status {
            0 => {}
            // SNMPv1 has no other word for the end of the tree.
            NO_SUCH_NAME if is_v1 => break,
            // The answer does not fit into one message.
            TOO_BIG if asked_for > 1 => {
                max_rep = asked_for / 2;
                continue;
            }
            NO_ACCESS | AUTHORIZATION_ERROR => {
                let reason = Some("accessDenied".to_string());
                return state.fail("authentication", reason, refusal(&reply));
            }
            _ => return state.fail("agentError", None, refusal(&reply)),
        }

        is_at_end = reply.varbinds.is_empty();
        for vb in reply.varbinds {
            let has_no_value = matches!(
                vb.value,
                SnmpValue::NoSuchObject | SnmpValue::NoSuchInstance | SnmpValue::EndOfMibView
            );
            if has_no_value || !oid_is_under(&vb.oid, &root_oid) {
                is_at_end = true;
                break;
            }
            if compare_oid_str(&vb.oid, &cursor) != Ordering::Greater {
                return state.fail(
                    "agentError",
                    None,
                    format!(
                        "SNMP agent returned non-increasing OID {} after {}",
                        vb.oid, cursor
                    ),
                );
            }
            cursor = vb.oid.clone();
            state.rows.push(format_walk_row(&vb));
            if state.rows.len() >= max_oids {
                return state.finish("oidLimit", None);
            }
        }
    }

    // A walk that finds nothing may have started at an object and not above one, such as
    // 1.3.6.1.2.1.1.5.0, the device's name. That one is read then, as `snmpwalk` does.
    if state.rows.is_empty() && state.after_oid.is_none() {
        state.request_count = state.request_count.saturating_add(1);
        let root = std::slice::from_ref(&root_oid);
        match session.get_scalars(root, req_timeout).await {
            Ok(read) => state.rows = read.iter().map(format_walk_row).collect(),
            // The device refuses it: the root is no object that these credentials may read.
            Err((cause, _)) if is_refusal(&cause) => {}
            Err(failure) => return state.unanswered(failure),
        }
    }
    state.finish("complete", None)
}
