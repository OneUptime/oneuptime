//! Keeps the warnings and errors that a global probe or the global Runner sent with its check-in
//! where OneUptime Health reads those of every process (Node's `FleetLogStream.keepCheckInLines`).

use crate::{valkey_hash_set_with_expiry, valkey_stream_add_capped_with_expiry, CacheError};
use chrono::{SecondsFormat, Utc};
use fred::prelude::Client;
use ou_runtime::fleet_logs::{this_process, Line, MOST_LINES, MOST_RAISED_LINES};
use serde_json::json;
use std::time::Duration;

/// A key lives a little longer than the day its lines are shown for (`KEY_TTL_SECONDS`).
const KEY_LIFE: Duration = Duration::from_secs(25 * 60 * 60);
/// How long Valkey may take for them (`WRITE_TIMEOUT_MS`).
const MAY_TAKE: Duration = Duration::from_secs(5);

/// Keeps `lines`, all sent by one process. A server without Valkey is a single process: it holds
/// them beside its own. What Valkey does not take is still in the log of the process that sent it.
pub async fn keep_sent_lines(valkey: Option<&Client>, lines: Vec<Line>) {
    let Some(valkey) = valkey else {
        for line in lines {
            this_process().hold(line);
        }
        return;
    };
    let kept = tokio::time::timeout(MAY_TAKE, add(valkey, &lines)).await;
    let why = match kept {
        Ok(Ok(())) => return,
        Ok(Err(error)) => error.to_string(),
        Err(_) => format!("no answer in {} seconds", MAY_TAKE.as_secs()),
    };
    tracing::debug!("Could not keep the log lines of a check-in in Valkey: {why}");
}

async fn add(valkey: &Client, lines: &[Line]) -> Result<(), CacheError> {
    let Some(sender) = lines.first().and_then(|line| line.sent_by.as_ref()) else {
        return Ok(());
    };
    let role = sender.role;
    let entries = |is_raised: bool| -> Vec<String> {
        lines
            .iter()
            .filter(|line| line.is_raised() == is_raised)
            .map(entry)
            .collect()
    };
    for (stream, lines, most) in [
        (format!("fleet-logs:{role}"), entries(false), MOST_LINES),
        (
            format!("fleet-logs-raised:{role}"),
            entries(true),
            MOST_RAISED_LINES,
        ),
    ] {
        valkey_stream_add_capped_with_expiry(
            valkey,
            &stream,
            "line",
            &lines,
            most as u64,
            KEY_LIFE,
        )
        .await?;
    }
    // The processes a reader can choose from, and when each last sent a line.
    let process = json!([role, sender.replica]).to_string();
    let now = Utc::now().timestamp_millis().to_string();
    valkey_hash_set_with_expiry(valkey, "fleet-logs-replicas", &process, &now, KEY_LIFE).await
}

/// The line as a stream holds it: Node's `FleetLogRecord` without its id.
fn entry(line: &Line) -> String {
    let sender = line.sent_by.as_ref();
    json!({
        "time": line.at.to_rfc3339_opts(SecondsFormat::Millis, true),
        "level": line.level,
        "role": sender.map(|sender| sender.role),
        "replica": sender.map(|sender| &sender.replica),
        "reference": line.reference,
        "message": line.text,
        "stack": sender.and_then(|sender| sender.stack.as_ref()),
    })
    .to_string()
}
