//! `oneuptime backup-check-in`: tells OneUptime that a backup finished, so
//! the Backups item of the Admin Dashboard's Server Setup page measures a
//! Kubernetes install's backups (#12904), as
//! `packages/App/scripts/backup-check-in.js` does, which the app image ran
//! with Node.js:
//!
//! ```text
//! oneuptime backup-check-in succeeded|failed [--finished-at <time>] [--size-bytes <bytes>]
//! oneuptime backup-check-in cloudnativepg
//! ```
//!
//! The first says how a backup any tool made went: run in the app's pod
//! (kubectl exec, a Velero hook) once it has finished. The second says how
//! the newest CloudNativePG Backup of the release went, as the chart's
//! CronJob runs it every hour (templates/postgresql-cnpg-backup-report.yaml):
//! it lists the namespace's `backups.postgresql.cnpg.io` as the pod's
//! service account and keeps the cluster's; "completed" succeeded, "failed"
//! failed, and while the newest is pending or running nothing is sent.
//!
//! Either posts `{ succeeded, finishedAt, sizeInBytes, source: "kubernetes" }`
//! to the app's POST /api/admin/health/backup-run with the key the pod holds
//! (the file ONEUPTIME_SECRET_FILE names, else ONEUPTIME_SECRET), URI-encoded,
//! never a key OneUptime ships, following no redirect. It exits 0 once
//! OneUptime was told or when there was nothing to tell yet, and 1 when it
//! was not told. What it says is the script's, but for the command it names,
//! and but for a time given in words, which V8's `Date.parse` guesses at and
//! this does not: `--finished-at` takes an ISO time, as the docs say.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::io::Write;
use std::time::Duration;

use chrono::{DateTime, FixedOffset, Local, NaiveDate, NaiveTime, TimeZone, Utc};
use clap::Args;
use ou_http_kit::cluster_key::{encode_cluster_key_header_value, CLUSTER_KEY_HEADER};
use serde_json::{json, Map, Value};

use crate::http::{code_of, exchange, Answer, NoAnswer, Request};

/// Where the app takes it (`BACKUP_SCRIPT_RUN_PATH`, under /api/admin/health).
pub const BACKUP_CHECK_IN_PATH: &str = "/api/admin/health/backup-run";

/// What made the backups, as the server tells them apart from `npm run backup`'s.
const SOURCE: &str = "kubernetes";

/// The phases of a CloudNativePG Backup that say how it ended.
const SUCCEEDED_PHASE: &str = "completed";
const FAILED_PHASE: &str = "failed";

/// Where a pod's service account is mounted.
pub const SERVICE_ACCOUNT_DIR: &str = "/var/run/secrets/kubernetes.io/serviceaccount";

/// How long one request may take.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Backups listed per request: they pile up, a snapshot a day, until deleted.
const PAGE_SIZE: usize = 500;

/// Maximum pages walked before stopping so a looping API server cannot spin indefinitely.
const MAX_BACKUP_PAGES: usize = 200;

/// Maximum total Backup resources accumulated across pages.
const MAX_BACKUP_ITEMS: usize = 100_000;

/// The most of an answer read: a page of Backups is a few megabytes at most.
const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;

/// What it says when it is not told what to tell.
pub const USAGE: &str = "Say how the backup went: oneuptime backup-check-in succeeded, or failed, once it has finished. Add --finished-at 2026-12-04T03:00:00Z when it finished earlier, and --size-bytes <bytes> to say how big it is. oneuptime backup-check-in cloudnativepg tells OneUptime about the newest CloudNativePG backup instead.";

/// `oneuptime backup-check-in`'s words, read as the script reads its own.
#[derive(Debug, Clone, Args)]
pub struct BackupCheckInArgs {
    /// succeeded or failed, then --finished-at <time> and --size-bytes <bytes>; or cloudnativepg.
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    pub words: Vec<String>,
}

/// The settings it reads, as `process.env` gives them.
pub type Env<'a> = &'a dyn Fn(&str) -> Option<String>;

/// A setting, when it is set to something: `process.env[key] || …`.
fn setting(env: Env<'_>, key: &str) -> Option<String> {
    env(key).filter(|value| !value.is_empty())
}

/// What it was asked to tell: the check-in and how its lines name it, or
/// the line that says why there is none, and the exit code.
enum Decided {
    Tell { check_in: Value, what: String },
    Say { line: String, code: i32 },
}

/// Tells the app, and says what happened on `out`: 0 when it was told or
/// there was nothing to tell yet, 1 when it was not told.
pub async fn check_in(
    words: &[String],
    env: Env<'_>,
    timeout: Duration,
    out: &mut dyn Write,
) -> i32 {
    let key_file = env("ONEUPTIME_SECRET_FILE")
        .unwrap_or_default()
        .trim()
        .to_string();
    let (secret, key_file_error) = if key_file.is_empty() {
        (setting(env, "ONEUPTIME_SECRET").unwrap_or_default(), None)
    } else {
        match read_text(&key_file) {
            Ok(key) => (key.trim().to_string(), None),
            Err(error) => (String::new(), Some(error)),
        }
    };
    let decided = if words.first().map(String::as_str) == Some("cloudnativepg") {
        cloud_native_pg_check_in(env, timeout).await
    } else {
        check_in_of_arguments(words)
    };
    let (check_in, what) = match decided {
        Decided::Tell { check_in, what } => (check_in, what),
        Decided::Say { line, code } => {
            say(out, &line);
            return code;
        }
    };
    // A key OneUptime ships, which it refuses from every caller, is never sent.
    let (line, code) = match encode_cluster_key_header_value(&secret) {
        Ok(key) => tell(env, &key, &check_in, &what, &key_file, timeout).await,
        Err(_) => (not_told(&what, &key_file, key_file_error.as_deref()), 1),
    };
    say(out, &line);
    code
}

/// `oneuptime backup-check-in` in this pod.
pub async fn main(args: &BackupCheckInArgs) -> i32 {
    let env = |key: &str| std::env::var(key).ok();
    check_in(&args.words, &env, REQUEST_TIMEOUT, &mut std::io::stdout()).await
}

fn say(out: &mut dyn Write, line: &str) {
    let _ = writeln!(out, "{line}");
}

/// Why a key the app would refuse from every caller was not sent.
fn not_told(what: &str, key_file: &str, key_file_error: Option<&str>) -> String {
    match key_file_error {
        Some(error) => format!("OneUptime was not told that {what}: the cluster key's file, {key_file} (ONEUPTIME_SECRET_FILE), could not be read ({error}). Check that the top-level extraVolumeMounts that hold that path put it there in this pod, readable by the user OneUptime runs as."),
        None if !key_file.is_empty() => format!("OneUptime was not told that {what}: the cluster key in {key_file} (ONEUPTIME_SECRET_FILE) is empty or a value OneUptime ships, and OneUptime refuses that from every caller. Put a long random value where that file comes from, such as your secret store, then restart OneUptime's pods, which read it only as they start: kubectl rollout restart deployment."),
        None => format!("OneUptime was not told that {what}: the cluster key this pod holds (oneuptimeSecret) is empty or a value OneUptime ships, and OneUptime refuses that from every caller. Set oneuptimeSecret to a long random value, or leave it empty for the chart to make one, and run helm upgrade."),
    }
}

/// Posts the check-in to the app with `key`: the line to say, and the exit code.
async fn tell(
    env: Env<'_>,
    key: &str,
    check_in: &Value,
    what: &str,
    key_file: &str,
    timeout: Duration,
) -> (String, i32) {
    // The app: its Service, as the chart names it to every pod, or else the app in its own pod.
    let host = setting(env, "SERVER_APP_HOSTNAME").unwrap_or_else(|| "127.0.0.1".to_string());
    let port = setting(env, "APP_PORT").or_else(|| setting(env, "PORT"));
    let port = port.as_deref().unwrap_or("3002");
    let url = format!("http://{host}:{port}{BACKUP_CHECK_IN_PATH}");
    let answer = request(
        reqwest::Method::POST,
        &url,
        vec![(CLUSTER_KEY_HEADER.to_string(), key.to_string())],
        Some(check_in.clone()),
        None,
        timeout,
    )
    .await;
    if let Ok(Answer { status: 200, .. }) = answer {
        return (format!("OneUptime was told that {what}. The Backups item of the Admin Dashboard's Server Setup page shows it."), 0);
    }
    let said = answer_of(&answer, timeout).await;
    let refused = matches!(
        answer,
        Ok(Answer {
            status: 400..=499,
            ..
        })
    );
    let line = match (refused, key_file.is_empty()) {
        (true, false) => format!("OneUptime did not take being told that {what} ({said}). A key it refuses, read from {key_file} (ONEUPTIME_SECRET_FILE) as the app's pods read it, means the file holds another key than when they started: restart them, so that each reads it again (kubectl rollout restart deployment)."),
        (true, true) => format!("OneUptime did not take being told that {what} ({said}). A key it refuses means this pod and the app's read different values of oneuptimeSecret: see that they read the same Secret."),
        (false, _) => format!("OneUptime could not be told that {what}, at {url} ({said}). See that the app's pods run: kubectl get pods."),
    };
    (line, 1)
}

/// One request, following no redirect, with the Host header Node sends.
async fn request(
    method: reqwest::Method,
    url: &str,
    headers: Vec<(String, String)>,
    body: Option<Value>,
    ca: Option<String>,
    timeout: Duration,
) -> Result<Answer, NoAnswer> {
    let host = reqwest::Url::parse(url)
        .ok()
        .and_then(|url| {
            let host = url.host_str()?.to_string();
            Some(
                url.port()
                    .map_or(host.clone(), |port| format!("{host}:{port}")),
            )
        })
        .unwrap_or_default();
    exchange(&Request {
        method,
        url: url.to_string(),
        host,
        headers,
        body,
        limit: MAX_BODY_BYTES,
        timeout,
        ca,
    })
    .await
}

/// What an answer was, in a few words, with the message a refusal carries.
async fn answer_of(answer: &Result<Answer, NoAnswer>, timeout: Duration) -> String {
    match answer {
        Ok(answer) => {
            let message = answer
                .json
                .as_ref()
                .and_then(|json| json.get("message"))
                .and_then(Value::as_str)
                .filter(|message| !message.is_empty());
            message.map_or_else(
                || format!("HTTP {}", answer.status),
                |message| format!("HTTP {}: {message}", answer.status),
            )
        }
        Err(no_answer) => error_text(no_answer, timeout).await,
    }
}

/// Why a request got no answer, in the words Node's errors have: their
/// code, then their message.
async fn error_text(no_answer: &NoAnswer, timeout: Duration) -> String {
    let error = match no_answer {
        NoAnswer::BadHeader(name) => {
            return format!("ERR_INVALID_CHAR: Invalid character in header content [\"{name}\"]")
        }
        NoAnswer::Failed(error) => error,
    };
    if error.is_timeout() {
        return format!("no answer within {} s", timeout.as_secs());
    }
    if error.is_builder() {
        return "ERR_INVALID_URL: Invalid URL".to_string();
    }
    let code = code_of(error);
    let url = error.url();
    let host = url.and_then(|url| url.host_str()).unwrap_or_default();
    match code.as_str() {
        "ECONNREFUSED" | "EHOSTUNREACH" | "ENETUNREACH" | "ETIMEDOUT" => {
            let port = url
                .and_then(reqwest::Url::port_or_known_default)
                .unwrap_or_default();
            let address = address_of(host, port).await;
            format!("{code}: connect {code} {address}:{port}")
        }
        "ENOTFOUND" => format!("ENOTFOUND: getaddrinfo ENOTFOUND {host}"),
        "ECONNRESET" if was_reset(error) => "ECONNRESET: read ECONNRESET".to_string(),
        "ECONNRESET" => "ECONNRESET: socket hang up".to_string(),
        "ERROR" => innermost(error),
        // Of TLS: `CERT_HAS_EXPIRED: certificate has expired`.
        _ => format!("{code}: {}", innermost(error)),
    }
}

/// The address a connection to `host` (as a URL writes it) went to, as Node
/// names it: an IP address as it is, without an IPv6 address's brackets,
/// and a name as the first address it resolves to. Where a name resolves
/// to more than one and each refuses, Node says only "AggregateError".
async fn address_of(host: &str, port: u16) -> String {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let first = tokio::net::lookup_host((host, port))
        .await
        .ok()
        .and_then(|mut addresses| addresses.next());
    first.map_or(host.to_string(), |address| address.ip().to_string())
}

/// Whether the connection was reset, rather than closed before an answer.
fn was_reset(error: &reqwest::Error) -> bool {
    ou_http_kit::causes(error).any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::ConnectionReset)
    })
}

/// The words of the innermost cause of `error`.
fn innermost(error: &reqwest::Error) -> String {
    let mut words = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        words = cause.to_string();
        source = cause.source();
    }
    words
}

/// A file's text, or why it could not be read, in Node's words.
fn read_text(path: &str) -> Result<String, String> {
    std::fs::read(path)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .map_err(|error| fs_error_text(&error, path))
}

/// What Node says of a file `fs.readFileSync` could not read.
pub fn fs_error_text(error: &std::io::Error, path: &str) -> String {
    match error.raw_os_error() {
        Some(2) => format!("ENOENT: no such file or directory, open '{path}'"),
        Some(13) => format!("EACCES: permission denied, open '{path}'"),
        Some(20) => format!("ENOTDIR: not a directory, open '{path}'"),
        Some(21) => "EISDIR: illegal operation on a directory, read".to_string(),
        _ => error.to_string(),
    }
}

/// What a backup tool says of its backup.
fn check_in_of_arguments(words: &[String]) -> Decided {
    let usage = || Decided::Say {
        line: USAGE.to_string(),
        code: 1,
    };
    let outcome = words.first().map_or("", String::as_str);
    if outcome != "succeeded" && outcome != "failed" {
        return usage();
    }
    let (mut finished_at, mut size_bytes) = (None, None);
    let mut rest = words[1..].iter();
    while let Some(word) = rest.next() {
        let (name, value) = match word.split_once('=') {
            Some((name, value)) => (name, value.to_string()),
            None => (word.as_str(), rest.next().cloned().unwrap_or_default()),
        };
        match name {
            "--finished-at" => finished_at = Some(value),
            "--size-bytes" => size_bytes = Some(value),
            _ => return usage(),
        }
    }
    let mut check_in = Map::new();
    check_in.insert("succeeded".to_string(), json!(outcome == "succeeded"));
    let mut what = format!("a backup {outcome}");
    if let Some(given) = finished_at {
        let Some(time) = time_of(&given) else {
            return Decided::Say {
                line: format!("--finished-at takes the time the backup finished, such as 2026-12-04T03:00:00Z, not \"{given}\"."),
                code: 1,
            };
        };
        let time = iso_of(&time);
        what = format!("{what} at {time}");
        check_in.insert("finishedAt".to_string(), json!(time));
    }
    if let Some(given) = size_bytes {
        let Some(size) = bytes_of(&given) else {
            return Decided::Say {
                line: format!("--size-bytes takes the size of the backup in bytes, a whole number, not \"{given}\"."),
                code: 1,
            };
        };
        check_in.insert("sizeInBytes".to_string(), size);
    }
    check_in.insert("source".to_string(), json!(SOURCE));
    Decided::Tell {
        check_in: Value::Object(check_in),
        what,
    }
}

/// A size in bytes: digits alone, as `/^\d+$/` takes them, read as `parseInt` reads them.
fn bytes_of(text: &str) -> Option<Value> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse::<u64>()
        .map(Value::from)
        .or_else(|_| text.parse::<f64>().map(Value::from))
        .ok()
}

/// The time `text` names, as `Date.parse` reads the date-time format
/// JavaScript defines (an ISO time, with a space allowed for the `T`): a
/// date alone is UTC, a date and time with no offset is local time.
pub fn time_of(text: &str) -> Option<DateTime<Utc>> {
    let bytes = text.as_bytes();
    let number = |from: usize, width: usize| -> Option<u32> {
        bytes
            .get(from..from + width)?
            .iter()
            .try_fold(0, |sum, digit| {
                digit
                    .is_ascii_digit()
                    .then(|| sum * 10 + u32::from(digit - b'0'))
            })
    };
    let year = i32::try_from(number(0, 4)?).ok()?;
    let mut at = 4;
    let (mut month, mut day) = (1, 1);
    if bytes.get(at) == Some(&b'-') {
        month = number(at + 1, 2)?;
        at += 3;
        if bytes.get(at) == Some(&b'-') {
            day = number(at + 1, 2)?;
            at += 3;
        }
    }
    let date = NaiveDate::from_ymd_opt(year, month, day)?;
    if at == bytes.len() {
        return Some(date.and_time(NaiveTime::MIN).and_utc());
    }
    if !matches!(bytes.get(at), Some(b'T' | b' ')) || bytes.get(at + 3) != Some(&b':') {
        return None;
    }
    let (hour, minute) = (number(at + 1, 2)?, number(at + 4, 2)?);
    at += 6;
    let (mut second, mut milli) = (0, 0);
    if bytes.get(at) == Some(&b':') {
        second = number(at + 1, 2)?;
        at += 3;
        if bytes.get(at) == Some(&b'.') {
            let digits = bytes[at + 1..]
                .iter()
                .take_while(|byte| byte.is_ascii_digit())
                .count();
            if digits == 0 {
                return None;
            }
            let kept = digits.min(3);
            milli = number(at + 1, kept)? * 10_u32.pow(u32::try_from(3 - kept).ok()?);
            at += 1 + digits;
        }
    }
    let time = date.and_time(NaiveTime::from_hms_milli_opt(hour, minute, second, milli)?);
    let offset = match &bytes[at..] {
        [] => {
            return Local
                .from_local_datetime(&time)
                .earliest()
                .map(|time| time.to_utc())
        }
        [b'Z'] => 0,
        [sign @ (b'+' | b'-'), _, _, b':', _, _] => {
            let minutes = number(at + 1, 2)? * 60 + number(at + 4, 2)?;
            let seconds = i32::try_from(minutes * 60).ok()?;
            if *sign == b'-' {
                -seconds
            } else {
                seconds
            }
        }
        _ => return None,
    };
    FixedOffset::east_opt(offset)?
        .from_local_datetime(&time)
        .single()
        .map(|time| time.to_utc())
}

/// A time as `Date.prototype.toISOString` writes it.
pub fn iso_of(time: &DateTime<Utc>) -> String {
    time.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// A time a Backup holds, in milliseconds, or none.
fn millis_of(value: Option<&Value>) -> Option<i64> {
    time_of(value?.as_str()?).map(|time| time.timestamp_millis())
}

/// Whether JavaScript takes `value` as true.
fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|number| number != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// `String(value)` of a Backup's name or phase. Kubernetes keeps both as
/// strings, but the script takes any JSON: an array is its items joined by
/// commas (a null one as nothing), an object "[object Object]", and a
/// number, true, false and null their JSON, which is how JavaScript writes
/// them too but for a number with an exponent or a fraction of zero.
fn js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_string(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                item => js_string(Some(item)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".to_string(),
        Some(value) => value.to_string(),
    }
}

/// The API server, as every pod is told it (an IPv6 address in brackets).
pub fn api_server_url(env: Env<'_>) -> String {
    let Some(host) = setting(env, "KUBERNETES_SERVICE_HOST") else {
        return "https://kubernetes.default.svc".to_string();
    };
    let port = setting(env, "KUBERNETES_SERVICE_PORT").unwrap_or_else(|| "443".to_string());
    if host.contains(':') {
        format!("https://[{host}]:{port}")
    } else {
        format!("https://{host}:{port}")
    }
}

/// A query's value, as `URLSearchParams` writes it.
fn form_encoded(text: &str) -> String {
    let mut encoded = String::new();
    for byte in text.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                encoded.push(char::from(byte));
            }
            b' ' => encoded.push('+'),
            byte => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

/// Every Backup in the namespace, a page at a time, or why not and the
/// status of the answer that said so. The service account may get and list
/// Backups, and nothing else.
async fn list_backups(
    env: Env<'_>,
    namespace: &str,
    timeout: Duration,
) -> Result<Vec<Value>, (String, Option<u16>)> {
    let api_url =
        setting(env, "ONEUPTIME_BACKUP_REPORT_API_URL").unwrap_or_else(|| api_server_url(env));
    let api_url = api_url.trim_end_matches('/');
    let account = setting(env, "ONEUPTIME_BACKUP_REPORT_SERVICE_ACCOUNT_DIR");
    let account = account.as_deref().unwrap_or(SERVICE_ACCOUNT_DIR);
    let (token, ca) = match (
        read_text(&format!("{account}/token")),
        read_text(&format!("{account}/ca.crt")),
    ) {
        (Ok(token), Ok(ca)) => (token.trim().to_string(), ca),
        (Err(error), _) | (_, Err(error)) => {
            return Err((
                format!("the pod has no service account token to read them with ({error})"),
                None,
            ))
        }
    };
    let ca = api_url.starts_with("https:").then_some(ca);
    let mut items = Vec::new();
    let mut next = String::new();
    let mut seen_tokens: HashSet<String> = HashSet::new();
    for _ in 0..MAX_BACKUP_PAGES {
        let mut query = format!("limit={PAGE_SIZE}");
        if !next.is_empty() {
            query = format!("{query}&continue={}", form_encoded(&next));
        }
        let answer = request(
            reqwest::Method::GET,
            &format!("{api_url}/apis/postgresql.cnpg.io/v1/namespaces/{namespace}/backups?{query}"),
            vec![
                ("Authorization".to_string(), format!("Bearer {token}")),
                ("Accept".to_string(), "application/json".to_string()),
            ],
            None,
            ca.clone(),
            timeout,
        )
        .await;
        let page = match &answer {
            Ok(Answer {
                status: 200,
                json: Some(page),
                ..
            }) => page,
            Ok(Answer { status: 200, .. }) => {
                return Err((
                    "the API server's answer is not a list of Backups".to_string(),
                    None,
                ))
            }
            Ok(Answer { status, .. }) => {
                return Err((answer_of(&answer, timeout).await, Some(*status)))
            }
            Err(_) => return Err((answer_of(&answer, timeout).await, None)),
        };
        let Some(listed) = page.get("items").and_then(Value::as_array) else {
            return Err((
                "the API server's answer is not a list of Backups".to_string(),
                None,
            ));
        };
        let room = MAX_BACKUP_ITEMS.saturating_sub(items.len());
        items.extend(listed.iter().take(room).cloned());
        if items.len() >= MAX_BACKUP_ITEMS {
            return Ok(items);
        }
        next = page
            .pointer("/metadata/continue")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if next.is_empty() || !seen_tokens.insert(next.clone()) {
            return Ok(items);
        }
    }
    Ok(items)
}

/// The newest of a cluster's Backups: by when it was made, then by name,
/// as a ScheduledBackup names each after the time it made it. Kubernetes
/// names are lowercase letters, digits, `-` and `.`, which `localeCompare`
/// orders as their bytes are.
fn newest_backup_of<'a>(items: &'a [Value], cluster: &str) -> Option<&'a Value> {
    let mut of_cluster: Vec<&Value> = items
        .iter()
        .filter(|item| item.pointer("/spec/cluster/name").and_then(Value::as_str) == Some(cluster))
        .collect();
    let made = |item: &Value| millis_of(item.pointer("/metadata/creationTimestamp")).unwrap_or(0);
    let name = |item: &Value| js_string(item.pointer("/metadata/name"));
    of_cluster.sort_by(|a, b| match made(b).cmp(&made(a)) {
        Ordering::Equal => name(b).cmp(&name(a)),
        order => order,
    });
    of_cluster.first().copied()
}

/// When a Backup finished, as an ISO time: status.stoppedAt, else when it
/// started (a failed one may have no stop), else when it was made.
fn finished_at_of(backup: &Value) -> Option<String> {
    [
        "/status/stoppedAt",
        "/status/startedAt",
        "/metadata/creationTimestamp",
    ]
    .iter()
    .find_map(|pointer| millis_of(backup.pointer(pointer)))
    .and_then(DateTime::from_timestamp_millis)
    .map(|time| iso_of(&time))
}

/// How the newest CloudNativePG backup of the release went, or why there is
/// nothing to tell (0) or it could not be read (1).
async fn cloud_native_pg_check_in(env: Env<'_>, timeout: Duration) -> Decided {
    let namespace = setting(env, "ONEUPTIME_BACKUP_REPORT_NAMESPACE").unwrap_or_default();
    let cluster = setting(env, "ONEUPTIME_BACKUP_REPORT_CLUSTER").unwrap_or_default();
    if !is_namespace_name(&namespace) || cluster.is_empty() {
        return Decided::Say {
            line: "Nothing to tell OneUptime: ONEUPTIME_BACKUP_REPORT_NAMESPACE and ONEUPTIME_BACKUP_REPORT_CLUSTER say whose CloudNativePG backups to read, as the chart's CronJob sets them.".to_string(),
            code: 1,
        };
    }
    let items = match list_backups(env, &namespace, timeout).await {
        Ok(items) => items,
        Err((error, status)) => {
            let why = match status {
                Some(401 | 403) => " The CronJob's service account may get and list backups.postgresql.cnpg.io in this namespace: see that its Role and RoleBinding are there.",
                Some(404) => " The API server does not serve CloudNativePG's Backups: see that the CloudNativePG operator runs.",
                _ => "",
            };
            return Decided::Say {
                line: format!("Could not read the CloudNativePG backups in the namespace {namespace} ({error}), so OneUptime was not told about them.{why}"),
                code: 1,
            };
        }
    };
    let Some(backup) = newest_backup_of(&items, &cluster) else {
        return Decided::Say {
            line: format!("The CloudNativePG cluster {cluster} has no backup yet, so there is nothing to tell OneUptime. The next run looks again."),
            code: 0,
        };
    };
    let name = backup.pointer("/metadata/name");
    let name = if is_truthy(name) {
        js_string(name)
    } else {
        "(no name)".to_string()
    };
    let phase = backup.pointer("/status/phase");
    let phase = if is_truthy(phase) {
        js_string(phase)
    } else {
        String::new()
    };
    if phase != SUCCEEDED_PHASE && phase != FAILED_PHASE {
        let phase = if phase.is_empty() { "pending" } else { &phase };
        return Decided::Say {
            line: format!("The newest backup of {cluster}, {name}, is {phase}, so it is not told yet. The next run tells it once it has ended."),
            code: 0,
        };
    }
    let mut check_in = Map::new();
    check_in.insert("succeeded".to_string(), json!(phase == SUCCEEDED_PHASE));
    let mut what = format!("the newest backup of {cluster}, {name}, {phase}");
    if let Some(finished_at) = finished_at_of(backup) {
        what = format!("{what} at {finished_at}");
        check_in.insert("finishedAt".to_string(), json!(finished_at));
    }
    check_in.insert("source".to_string(), json!(SOURCE));
    Decided::Tell {
        check_in: Value::Object(check_in),
        what,
    }
}

/// A namespace's name, as Kubernetes allows it (`^[a-z0-9]([-a-z0-9]*[a-z0-9])?$`):
/// it goes into the API's path as it is.
fn is_namespace_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let end = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    bytes.first().is_some_and(end)
        && bytes.last().is_some_and(end)
        && bytes.iter().all(|byte| end(byte) || *byte == b'-')
}
