//! What a backup tells OneUptime, as Scripts/Install/BackupScriptRun.js
//! tells it: `POST /api/admin/health/backup-run` at the ingress, with the
//! cluster-key header, for Server Setup to say when the last backup ran.

use ou_http_kit::cluster_key::{encode_cluster_key_header_value, CLUSTER_KEY_HEADER};
use serde_json::{json, Value};

use crate::http::{ask, Asked, Request, REQUEST_TIMEOUT};
use crate::ingress::{
    ingress_request_of, reads_proxy_protocol, INGRESS_PORT_SETTING, PROXY_PROTOCOL_SETTING,
};
use crate::settings::{is_placeholder_value, Environment};

/// Where a backup is told.
pub const BACKUP_SCRIPT_RUN_PATH: &str = "/api/admin/health/backup-run";

/// How a backup went, as backup.sh hands it to BackupScriptRun.js.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ran {
    /// pg_dump's exit status.
    pub status: i32,
    /// The dump's size, when there is one.
    pub size: Option<u64>,
    /// `ok`, `failed` or `skipped`.
    pub clickhouse: String,
    /// Refused for want of room.
    pub refused: bool,
    /// `ok`, `failed`, `skipped` or `clickhouse-not-copied`.
    pub offsite: String,
    /// `ok`, `failed`, `unchecked`, or empty when there was no check.
    pub verified: String,
    /// How long the check took.
    pub verify_seconds: Option<u64>,
    /// BACKUP_VERIFY=weekly.
    pub verify_weekly: bool,
}

/// `backupOutcomeOf`: the body.
pub fn outcome_of(ran: &Ran) -> Value {
    let size = ran.size.filter(|size| *size > 0);
    let succeeded = ran.status == 0 && size.is_some();
    let mut outcome =
        json!({ "succeeded": succeeded, "sizeInBytes": if succeeded { size } else { None } });
    outcome["clickhouse"] = json!(ran.clickhouse);
    if !succeeded && ran.refused {
        outcome["refused"] = json!("no-room");
    }
    outcome["offsite"] = json!(ran.offsite);
    if succeeded && !ran.verified.is_empty() {
        outcome["verified"] = json!(ran.verified);
        if let Some(seconds) = ran.verify_seconds.filter(|_| ran.verified != "unchecked") {
            outcome["verifySeconds"] = json!(seconds);
        }
    }
    if ran.verify_weekly {
        outcome["verifyWeekly"] = json!(true);
    }
    outcome
}

/// `describeAnswer`: whether OneUptime was told, and the line that says so.
pub fn describe_answer(asked: &Asked, outcome: &Value, ingress_url: &str) -> (bool, String) {
    let answer = match asked {
        Ok(answer) => answer,
        Err(code) => {
            return (false, format!("OneUptime did not answer at {ingress_url} ({code}), so it was not told about this backup. Start it with npm start, and the next backup tells it."));
        }
    };
    let said = |key: &str, value: &str| outcome.get(key).and_then(Value::as_str) == Some(value);
    let line = match answer.status {
        200 if said("refused", "no-room") => "OneUptime was told that this backup failed for lack of disk space: Server Setup in the Admin Dashboard says so until a backup succeeds.",
        200 if outcome["succeeded"] != json!(true) => "OneUptime was told that this backup failed: Server Setup in the Admin Dashboard says so until a backup succeeds.",
        200 if said("clickhouse", "failed") => "OneUptime was told that the ClickHouse part of this backup failed: Server Setup in the Admin Dashboard says so until a backup succeeds.",
        200 if said("verified", "failed") => "OneUptime was told that this backup does not restore: Server Setup in the Admin Dashboard says so until a restore check passes.",
        200 if said("offsite", "failed") => "OneUptime was told that this backup succeeded, and that copying it off the server failed: Server Setup in the Admin Dashboard says so until a backup is copied.",
        200 if said("verified", "unchecked") => "OneUptime was told about this backup, and that its restore check could not run: Server Setup in the Admin Dashboard says so until a check passes.",
        200 if said("verified", "ok") => "OneUptime was told about this backup, and that it restores: Server Setup in the Admin Dashboard shows when it was checked.",
        200 if said("offsite", "clickhouse-not-copied") => "OneUptime was told about this backup, and that its ClickHouse part stays where ClickHouse wrote it: Server Setup in the Admin Dashboard says so.",
        200 => "OneUptime was told about this backup: Server Setup in the Admin Dashboard shows when the last one finished.",
        404 => "This OneUptime does not record backups yet, so Server Setup still asks whether the server is backed up. Update it with npm run update, and the next backup tells it.",
        400..=499 => {
            return (false, format!("OneUptime did not accept ONEUPTIME_SECRET from config.env (HTTP {}), so it was not told about this backup. Run npm run doctor to see why.", answer.status));
        }
        status => return (false, format!("OneUptime could not record this backup (HTTP {status}). Run npm run doctor to see why.")),
    };
    (answer.status == 200, line.to_string())
}

/// `run`: OneUptime told how the backup went; the line that says whether it was.
pub async fn tell(env: &Environment, ran: &Ran) -> String {
    let outcome = outcome_of(ran);
    let secret = env
        .get("ONEUPTIME_SECRET")
        .unwrap_or_default()
        .trim()
        .to_string();
    if secret.is_empty() || is_placeholder_value(&secret) {
        return "config.env has no ONEUPTIME_SECRET of its own, so OneUptime was not told about this backup. npm start sets one.".to_string();
    }
    let ingress = ingress_request_of(
        env.get(INGRESS_PORT_SETTING),
        reads_proxy_protocol(env.get(PROXY_PROTOCOL_SETTING)),
    );
    let (url, host) = ingress.map_or(
        ("http://localhost".to_string(), "localhost".to_string()),
        |ingress| (ingress.url, ingress.host),
    );
    // A placeholder or an empty key is never sent, so it always encodes.
    let key = encode_cluster_key_header_value(&secret).unwrap_or_default();
    let asked = ask(&Request {
        method: reqwest::Method::POST,
        url: format!("{url}{BACKUP_SCRIPT_RUN_PATH}"),
        host,
        headers: vec![(CLUSTER_KEY_HEADER.to_string(), key)],
        body: Some(outcome.clone()),
        limit: 64 * 1024,
        timeout: REQUEST_TIMEOUT,
        ca: None,
    })
    .await;
    describe_answer(&asked, &outcome, &url).1
}
