//! THE INGRESS'S TLS CERTIFICATES, FROM THE APP (#12140), as
//! the Node.js sidecar's `CertificateFetch.js` copied them.
//!
//! It asks the app's `POST /api/ingress/certificates` for them with the
//! installation's cluster key, `ONEUPTIME_SECRET`: URI-encoded, in the header
//! alone, to the app's address the ingress proxies to, never HOST, and
//! following no redirect (`ou_http_kit::post_internal_with_cluster_key_for_answer`).
//!
//! run.sh starts it first, and starts the database fallback instead, for as
//! long as the container runs, when this exits with
//! [`FALL_BACK_EXIT_STATUS`](crate::FALL_BACK_EXIT_STATUS): when it cannot
//! ask the app.
//!   - At once when `ONEUPTIME_SECRET` is unset or a value this repository
//!     ships, which the app refuses from every caller.
//!   - When the app has no route for the certificates, being older than this
//!     ingress, or refuses the key, and still does
//!     [`FIRST_COPY_GRACE`](crate::FIRST_COPY_GRACE) after the first copy
//!     began. Once the app has answered, this never falls back: a refusal is
//!     then retried as any failure.
//!
//! WHAT IT COPIES, AND WHEN
//!   - the primary host's certificate, every minute, when `PROVISION_SSL` is
//!     true; nginx is configured for it and reloaded when it changes. When
//!     `SSL_CERTIFICATE_FILE` and `SSL_CERTIFICATE_KEY_FILE` are set, it is
//!     your own certificate for HOST, copied from those files instead, and
//!     the app is never asked for one;
//!   - the custom domains' certificates, every fifteen minutes (every minute
//!     in development). nginx reads those files as each TLS handshake asks
//!     for them, so it needs no reload.
//!
//! The app answers with one JSON object a line: a certificate, its key and
//! its domain on each line, and on the last one the set's ETag. The next
//! time, this sends the ETag, and when nothing changed the app answers with
//! the last line alone. An answer that ends before its last line counts for
//! nothing. A file is written only when its bytes changed, atomically, and a
//! private key is `0600` and owned by the user nginx's workers run as. A
//! domain no longer served keeps its files.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ou_admin::text::js_trim;
use parking_lot::Mutex;
use serde_json::{json, Value};

use crate::files::{canonicalize_pem_for_nginx, node_error, write_if_changed, KeyOwner};
use crate::from_database::Job;
use crate::host_certificate::{self, fix_of, where_of, Level, SERVER_CERTS_FOLDER};
use crate::nginx::configure_primary_host;
use crate::own_telemetry::count_run;
use crate::readiness::{nginx_problem, FirstCopies};
use crate::status::Readiness;
use crate::{
    custom_domains_every, Clock, Env, Log, LogLevel, Paths, FIRST_COPY_GRACE, FIRST_COPY_RETRY,
    PRIMARY_HOST_EVERY,
};

/// The longest line that is read: a certificate chain and its key are a few
/// kilobytes, and a customer's own is as long as they uploaded it.
pub const MAXIMUM_LINE_LENGTH: usize = 1024 * 1024;

/// The longest domain a file is named for.
const MAXIMUM_DOMAIN_LENGTH: usize = 253;

/// How long the app may take to accept the connection.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// How long the app may take to send the next bytes of its answer, as Node's
/// `fetch` waits for them.
const READ_TIMEOUT: Duration = Duration::from_secs(300);

/// A set of certificates the app is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Set {
    /// The primary host's certificate.
    PrimaryHost,
    /// The custom domains' certificates.
    CustomDomains,
}

impl Set {
    /// Every set, in the order they are copied.
    pub const ALL: [Self; 2] = [Self::PrimaryHost, Self::CustomDomains];

    /// The set as the app's route names it.
    pub fn name(self) -> &'static str {
        match self {
            Self::PrimaryHost => "primary-host",
            Self::CustomDomains => "custom-domains",
        }
    }

    /// The set, as the log says it.
    pub fn description(self) -> &'static str {
        match self {
            Self::PrimaryHost => "the primary host's certificate",
            Self::CustomDomains => "the custom domains' certificates",
        }
    }

    /// The set's folder under the certificates' folder, as
    /// `default.conf.template` names it.
    pub fn folder(self) -> &'static str {
        match self {
            Self::PrimaryHost => SERVER_CERTS_FOLDER,
            Self::CustomDomains => "StatusPageCerts",
        }
    }

    /// The job that copies the set, as the metrics name its runs: the
    /// primary host's has the name of the database sidecar's, which writes
    /// the same files.
    pub fn job(self) -> &'static str {
        match self {
            Self::PrimaryHost => Job::PrimaryHost.name(),
            Self::CustomDomains => "StatusPageCerts:WriteCertsToDisk",
        }
    }

    fn index(self) -> usize {
        match self {
            Self::PrimaryHost => 0,
            Self::CustomDomains => 1,
        }
    }
}

/// Why a copy from the app failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyError {
    /// The app will never answer this ingress: run.sh starts the database
    /// fallback.
    FallBack(String),
    /// The app answered, but not with the certificates: it has no route for
    /// them, or refuses this ingress's key.
    Refused(String),
    /// Anything else.
    Failed(String),
}

impl CopyError {
    /// What it says.
    pub fn message(&self) -> &str {
        match self {
            Self::FallBack(message) | Self::Refused(message) | Self::Failed(message) => message,
        }
    }
}

/// What one copy of a set did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Copied {
    /// The certificates the app sent.
    pub certificates: usize,
    /// The files whose bytes changed.
    pub files_written: usize,
    /// Certificates whose files could not be written to disk (#21741).
    pub write_failures: usize,
    /// Whether the app said nothing changed.
    pub unchanged: bool,
}

/// The app, where nginx proxies to it, and how this ingress asks it.
#[derive(Clone)]
pub struct AppSettings {
    /// `http://SERVER_APP_HOSTNAME:APP_PORT/api/ingress/certificates`.
    pub certificates_url: String,
    key: String,
    /// `PROVISION_SSL` is `true`.
    pub provision_ssl: bool,
    /// `SSL_CERTIFICATE_FILE` or `SSL_CERTIFICATE_KEY_FILE` is set.
    pub own_certificate: bool,
    /// How often each set is copied.
    pub intervals: [Duration; 2],
}

impl std::fmt::Debug for AppSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppSettings")
            .field("certificates_url", &self.certificates_url)
            .field("provision_ssl", &self.provision_ssl)
            .field("own_certificate", &self.own_certificate)
            .field("intervals", &self.intervals)
            .finish_non_exhaustive()
    }
}

/// The value of `key`, as JavaScript's `process.env[key] || fallback` reads it.
fn setting<'a>(env: &'a Env, key: &str, fallback: &'a str) -> &'a str {
    env.get(key)
        .map(String::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or(fallback)
}

impl AppSettings {
    /// The settings `env` gives. The key is the contents of the file
    /// `ONEUPTIME_SECRET_FILE` names, when it is set, without the spaces and
    /// line breaks around them; and `ONEUPTIME_SECRET` otherwise. A file that
    /// cannot be read leaves the key unset, and says why.
    pub fn from_env(env: &Env, log: &dyn Log) -> Self {
        let key_file = js_trim(setting(env, "ONEUPTIME_SECRET_FILE", "")).to_string();
        let key = if key_file.is_empty() {
            setting(env, "ONEUPTIME_SECRET", "").to_string()
        } else {
            read_key(&key_file, log)
        };
        let host = setting(env, "SERVER_APP_HOSTNAME", "app");
        let port = setting(env, "APP_PORT", "3002");
        Self {
            certificates_url: format!("http://{host}:{port}/api/ingress/certificates"),
            key,
            provision_ssl: env.get("PROVISION_SSL").map(String::as_str) == Some("true"),
            own_certificate: host_certificate::settings_of(env).is_some(),
            intervals: [PRIMARY_HOST_EVERY, custom_domains_every(env)],
        }
    }
}

/// The key in `file`, trimmed, or `""` when it cannot be read (`readKey`).
pub fn read_key(file: &str, log: &dyn Log) -> String {
    match std::fs::read(file) {
        Ok(bytes) => js_trim(&String::from_utf8_lossy(&bytes)).to_string(),
        Err(error) => {
            log.say(
                LogLevel::Error,
                &format!(
                    "Cannot read ONEUPTIME_SECRET_FILE, {file}: {}.",
                    node_error(&error, "open", std::path::Path::new(file))
                ),
            );
            String::new()
        }
    }
}

/// `count` and the word for it.
fn counted(count: usize, singular: &str, plural: &str) -> String {
    format!("{count} {}", if count == 1 { singular } else { plural })
}

/// A domain the files may be named for: lower-case labels of letters,
/// digits, hyphens and underscores, joined by dots. Never a path, nor a
/// hidden file.
fn can_name_files(domain: &str) -> bool {
    !domain.is_empty()
        && domain.len() <= MAXIMUM_DOMAIN_LENGTH
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
        })
}

/// `String(value)`, as JavaScript writes a value of a JSON line.
fn js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_string(),
        Some(Value::Null) => "null".to_string(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => js_string(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".to_string(),
    }
}

/// `String(line && line.domain)`: the domain a line names, as the log says it.
fn domain_shown(line: &Value) -> String {
    let falsy = match line {
        Value::Null => true,
        Value::Bool(flag) => !flag,
        Value::Number(number) => number.as_f64() == Some(0.0),
        Value::String(text) => text.is_empty(),
        Value::Array(_) | Value::Object(_) => false,
    };
    if falsy {
        js_string(Some(line))
    } else {
        js_string(line.get("domain"))
    }
}

/// What the app says it refused, from an error's JSON answer: in `message`
/// when a check answers itself, in `error` when the route hands the error on
/// to the app's error handler.
async fn refusal_of(response: reqwest::Response) -> String {
    let answer: Value = match response.text().await {
        Ok(text) => serde_json::from_str(&text).unwrap_or(Value::Null),
        Err(_) => Value::Null,
    };
    ["message", "error"]
        .iter()
        .find_map(|field| {
            answer
                .get(field)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
        })
        .unwrap_or_default()
        .to_string()
}

/// What a copy of a set has read so far.
#[derive(Debug, Default)]
struct Tally {
    last: Option<Value>,
    certificates: usize,
    files_written: usize,
    write_failures: usize,
    primary_changed: bool,
}

/// What a copy run keeps between copies.
#[derive(Debug)]
struct State {
    etags: [String; 2],
    copies: FirstCopies,
    primary_hostname: Option<String>,
    primary_reload_pending: bool,
    app_answered: bool,
    refusal: Option<String>,
    own_certificate_problem: Option<String>,
}

/// The certificates' copies from the app (`CertificateFetch.js`).
#[derive(Debug)]
pub struct FromApp {
    settings: AppSettings,
    paths: Paths,
    env: Env,
    log: Arc<dyn Log>,
    clock: Arc<dyn Clock>,
    owner: Arc<dyn KeyOwner>,
    state: Mutex<State>,
}

impl FromApp {
    /// Copies with `settings`, writing where `paths` say, as `env` gives your
    /// own certificate for HOST.
    pub fn new(
        settings: AppSettings,
        paths: Paths,
        env: Env,
        log: Arc<dyn Log>,
        clock: Arc<dyn Clock>,
        owner: Arc<dyn KeyOwner>,
    ) -> Self {
        let descriptions = Set::ALL.iter().map(|set| set.description()).collect();
        Self {
            settings,
            paths,
            env,
            log,
            clock,
            owner,
            state: Mutex::new(State {
                etags: [String::new(), String::new()],
                copies: FirstCopies::new(descriptions, "app", "The copies keep trying."),
                primary_hostname: None,
                primary_reload_pending: false,
                app_answered: false,
                refusal: None,
                own_certificate_problem: None,
            }),
        }
    }

    /// The settings it copies with.
    #[cfg(any(test, feature = "testkit"))]
    pub fn settings(&self) -> &AppSettings {
        &self.settings
    }

    fn say(&self, level: LogLevel, message: &str) {
        self.log.say(level, message);
    }

    /// Asks the app for a set's certificates: its answer, whose body the
    /// caller reads. `etag` is the set's last ETag, or `""` for all of it.
    async fn ask_the_app(&self, set: Set, etag: &str) -> Result<reqwest::Response, CopyError> {
        if ou_http_kit::is_shipped_secret_value(Some(&self.settings.key)) {
            return Err(CopyError::FallBack(
                "ONEUPTIME_SECRET is unset or still a value this repository ships, which the app refuses from every caller".to_string(),
            ));
        }
        ou_http_kit::post_internal_with_cluster_key_for_answer(
            &self.settings.certificates_url,
            &self.settings.key,
            &json!({"set": set.name(), "etag": etag}),
            CONNECT_TIMEOUT,
            READ_TIMEOUT,
        )
        .await
        // As Node's fetch says any failure to get an answer.
        .map_err(|_| CopyError::Failed("fetch failed".to_string()))
    }

    /// Writes one certificate the app sent: how many of its two files
    /// changed.
    async fn write_certificate(&self, set: Set, line: &Value) -> Result<usize, String> {
        let domain = line.get("domain").and_then(Value::as_str).unwrap_or("");
        let text = |field: &str| {
            line.get(field)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
        };
        let (Some(certificate), Some(key)) = (text("certificate"), text("key")) else {
            self.cannot_write(domain);
            return Ok(0);
        };
        if !can_name_files(domain) {
            self.cannot_write(domain);
            return Ok(0);
        }
        let directory = self.paths.certificates_directory.join(set.folder());
        std::fs::create_dir_all(&directory)
            .map_err(|error| node_error(&error, "mkdir", &directory))?;
        let certificate = canonicalize_pem_for_nginx(certificate);
        let key = canonicalize_pem_for_nginx(key);
        let mut written = 0;
        for (extension, content, is_private_key) in [
            ("crt", certificate.as_ref(), false),
            ("key", key.as_ref(), true),
        ] {
            let path = directory.join(format!("{domain}.{extension}"));
            if write_if_changed(&path, content, is_private_key, self.owner.as_ref())
                .map_err(|error| error.to_string())?
            {
                written += 1;
            }
        }
        if set == Set::PrimaryHost {
            self.state.lock().primary_hostname = Some(domain.to_string());
        }
        Ok(written)
    }

    fn cannot_write(&self, domain: &str) {
        let shown: String = domain.chars().take(80).collect();
        self.say(
            LogLevel::Error,
            &format!(
                "Not writing a certificate the app sent for {}: its domain cannot name a file, or its certificate or key is missing.",
                serde_json::to_string(&shown).unwrap_or_default()
            ),
        );
    }

    /// A line that is too long: the primary host's is the only one it has,
    /// and a custom domain's is counted and said. Asking again brings the
    /// same line, so it is no failed write, for which the set is asked for
    /// in full each time.
    fn leave_out(&self, set: Set, tally: &mut Tally, too_long: String) -> Result<(), CopyError> {
        if set == Set::PrimaryHost || tally.last.is_some() {
            return Err(CopyError::Failed(too_long));
        }
        tally.certificates += 1;
        self.say(
            LogLevel::Error,
            &format!("Not writing certificate {} the app sent: {too_long}. The other domains' certificates are still copied.", tally.certificates),
        );
        Ok(())
    }

    /// One line of the app's answer, in order.
    async fn on_line(&self, set: Set, line: Value, tally: &mut Tally) -> Result<(), CopyError> {
        if tally.last.is_some() {
            return Err(CopyError::Failed(
                "the app's answer goes on after its last line".to_string(),
            ));
        }
        if line.get("end") == Some(&Value::Bool(true)) {
            tally.last = Some(line);
            return Ok(());
        }
        tally.certificates += 1;
        // One domain whose files cannot be written must not keep the rest off disk.
        match self.write_certificate(set, &line).await {
            Ok(written) => {
                tally.files_written += written;
                tally.primary_changed =
                    tally.primary_changed || (set == Set::PrimaryHost && written > 0);
            }
            Err(error) if set == Set::PrimaryHost => return Err(CopyError::Failed(error)),
            Err(error) => {
                tally.write_failures += 1;
                self.say(
                    LogLevel::Error,
                    &format!(
                        "Could not write the certificate of {}: {error}",
                        domain_shown(&line)
                    ),
                );
            }
        }
        Ok(())
    }

    /// Each line of an answer, parsed, handed to `on_line` in order. A custom
    /// domain whose line is longer than any certificate is left out, as it
    /// arrives, and must not keep the rest off disk.
    async fn read_lines(
        &self,
        set: Set,
        mut response: reqwest::Response,
        tally: &mut Tally,
    ) -> Result<(), CopyError> {
        let parse = |bytes: &[u8]| -> Result<Option<Value>, CopyError> {
            let text = String::from_utf8_lossy(bytes);
            if js_trim(&text).is_empty() {
                return Ok(None);
            }
            serde_json::from_str(&text)
                .map(Some)
                .map_err(|error| CopyError::Failed(error.to_string()))
        };
        let too_long =
            || format!("a line of the app's answer is longer than {MAXIMUM_LINE_LENGTH} bytes");
        let mut pending: Vec<u8> = Vec::new();
        // While the bytes that arrive are still those of a line left out.
        let mut leaving_out = false;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| CopyError::Failed("terminated".to_string()))?
        {
            pending.extend_from_slice(&chunk);
            while let Some(newline) = pending.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = pending.drain(..=newline).collect();
                if std::mem::take(&mut leaving_out) {
                    continue;
                }
                if newline > MAXIMUM_LINE_LENGTH {
                    self.leave_out(set, tally, too_long())?;
                } else if let Some(line) = parse(&line[..newline])? {
                    self.on_line(set, line, tally).await?;
                }
            }
            if pending.len() > MAXIMUM_LINE_LENGTH && !leaving_out {
                self.leave_out(set, tally, too_long())?;
                leaving_out = true;
            }
            if leaving_out {
                pending.clear();
            }
        }
        if leaving_out {
            return Err(CopyError::Failed(too_long()));
        }
        if let Some(line) = parse(&pending)? {
            self.on_line(set, line, tally).await?;
        }
        Ok(())
    }

    /// nginx is configured for the primary host's certificate, and reloaded
    /// when `changed` or a reload is still owed: whether it is now.
    async fn configure(&self, hostname: &str, changed: bool) -> Result<(), String> {
        let reload = changed || self.state.lock().primary_reload_pending;
        match configure_primary_host(&self.paths, &self.env, hostname, reload).await {
            Ok(reloaded) => {
                self.state.lock().primary_reload_pending = false;
                if reloaded {
                    self.say(
                        LogLevel::Info,
                        &format!("Reloaded nginx for the certificate of {hostname}."),
                    );
                }
                Ok(())
            }
            Err(error) => {
                self.state.lock().primary_reload_pending = true;
                Err(error)
            }
        }
    }

    /// One copy of a set from the app: what it wrote. Fails when it could not
    /// read the set whole: [`CopyError::Refused`] when the app answered
    /// without it, and [`CopyError::FallBack`] when this ingress cannot ask
    /// the app at all.
    pub async fn copy_set(&self, set: Set) -> Result<Copied, CopyError> {
        let etag = self.state.lock().etags[set.index()].clone();
        let response = self.ask_the_app(set, &etag).await?;
        let url = &self.settings.certificates_url;
        match response.status().as_u16() {
            404 => {
                // Nothing to read.
                let _ = response.bytes().await;
                return Err(CopyError::Refused(format!(
                    "the app at {url} has no route for the ingress's certificates: it is older than this ingress"
                )));
            }
            400 => {
                let refusal = refusal_of(response).await;
                return Err(CopyError::Refused(format!(
                    "the app refused this ingress's ONEUPTIME_SECRET ({}): the app and the ingress need the same one",
                    if refusal.is_empty() { "HTTP 400" } else { &refusal }
                )));
            }
            200 => {}
            status => {
                let refusal = refusal_of(response).await;
                return Err(CopyError::Failed(format!(
                    "the app answered HTTP {status}{}",
                    if refusal.is_empty() {
                        String::new()
                    } else {
                        format!(": {refusal}")
                    }
                )));
            }
        }
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned())
            .unwrap_or_default();
        if !content_type.starts_with("application/x-ndjson") {
            // Nothing to read.
            let _ = response.bytes().await;
            return Err(CopyError::Refused(format!(
                "the app at {url} answered with {}, not with the ingress's certificates",
                if content_type.is_empty() {
                    "no content type"
                } else {
                    &content_type
                }
            )));
        }

        let mut tally = Tally::default();
        self.read_lines(set, response, &mut tally).await?;
        let Some(last) = tally.last else {
            return Err(CopyError::Failed(
                "the app's answer ended before its last line".to_string(),
            ));
        };
        let hostname = {
            let mut state = self.state.lock();
            if tally.write_failures == 0 {
                state.etags[set.index()] = last
                    .get("etag")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
            } else {
                // Do not keep the ETag when any certificate could not be written, so the next
                // copy asks the app for the set again even when nothing changed (#21741).
                state.etags[set.index()].clear();
            }
            state
                .primary_hostname
                .clone()
                .filter(|_| set == Set::PrimaryHost)
        };
        if let Some(hostname) = hostname {
            if let Err(error) = self.configure(&hostname, tally.primary_changed).await {
                // Tried again at the next copy, though the certificate will
                // not have changed: the configuration may already name it,
                // and nginx not serve it.
                self.say(
                    LogLevel::Error,
                    &format!("Could not configure nginx for the certificate of {hostname}: {error}. Trying again at the next copy."),
                );
            }
        }
        Ok(Copied {
            certificates: tally.certificates,
            files_written: tally.files_written,
            write_failures: tally.write_failures,
            unchanged: last.get("unchanged") == Some(&Value::Bool(true)),
        })
    }

    /// Your own certificate for HOST, copied into `ServerCerts` from the
    /// files `SSL_CERTIFICATE_FILE` and `SSL_CERTIFICATE_KEY_FILE` name, in
    /// place of the one the app has from Let's Encrypt. A pair that cannot be
    /// served is not copied, and is said once, until what is wrong with it
    /// changes: nginx keeps serving what it has.
    pub async fn copy_own_certificate(&self) -> Result<Copied, String> {
        let Some(read) = host_certificate::read_in_ingress(&self.env, self.clock.wall()) else {
            return Ok(Copied::default());
        };
        let (Some(certificate), Some(key)) = (&read.certificate_pem, &read.key_pem) else {
            let files = where_of(&self.env);
            let problem = read
                .findings
                .iter()
                .filter(|entry| entry.level != Level::Ok)
                .map(|entry| match fix_of(entry.id, &files) {
                    fix if fix.is_empty() => entry.message.clone(),
                    fix => format!("{} {fix}", entry.message),
                })
                .collect::<Vec<_>>()
                .join(" ");
            let mut state = self.state.lock();
            if state.own_certificate_problem.as_deref() != Some(problem.as_str()) {
                self.say(
                    LogLevel::Error,
                    &format!("Not serving your own certificate for HOST: {problem} Until it can be served, HOST keeps the certificate it has, and the files are read again every minute."),
                );
                state.own_certificate_problem = Some(problem);
            }
            return Ok(Copied::default());
        };
        self.state.lock().own_certificate_problem = None;
        let directory = self.paths.certificates_directory.join(SERVER_CERTS_FOLDER);
        std::fs::create_dir_all(&directory)
            .map_err(|error| node_error(&error, "mkdir", &directory))?;
        let mut files_written = 0;
        for (extension, content, is_private_key) in
            [("crt", certificate, false), ("key", key, true)]
        {
            let path = directory.join(format!("{}.{extension}", read.hostname));
            if write_if_changed(&path, content, is_private_key, self.owner.as_ref())
                .map_err(|error| error.to_string())?
            {
                files_written += 1;
            }
        }
        self.state.lock().primary_hostname = Some(read.hostname.clone());
        if files_written > 0 {
            let files = where_of(&self.env);
            for entry in &read.findings {
                if entry.level == Level::Warn {
                    self.say(
                        LogLevel::Error,
                        &format!("{} {}", entry.message, fix_of(entry.id, &files)),
                    );
                } else {
                    self.say(LogLevel::Info, &entry.message);
                }
            }
        }
        if let Err(error) = self.configure(&read.hostname, files_written > 0).await {
            self.say(
                LogLevel::Error,
                &format!(
                    "Could not configure nginx for your own certificate of {}: {error}. Trying again in a minute.",
                    read.hostname
                ),
            );
        }
        Ok(Copied {
            certificates: 1,
            files_written,
            write_failures: 0,
            unchanged: false,
        })
    }

    fn mark_copied(&self, set: Set) {
        if self.state.lock().copies.mark_copied(set.index()) {
            self.say(
                LogLevel::Info,
                "Every TLS certificate has been copied from the app to disk.",
            );
        }
    }

    fn has_copied(&self, set: Set) -> bool {
        self.state.lock().copies.has_copied(set.index())
    }

    /// Copies a set for as long as this runs: every interval, and every
    /// [`FIRST_COPY_RETRY`] until its first copy is done. Returns only when
    /// there is nothing to copy, or with [`CopyError::FallBack`].
    pub async fn keep_copying(&self, set: Set) -> Result<(), CopyError> {
        let interval = self.settings.intervals[set.index()];
        loop {
            self.state.lock().copies.begin(self.clock.now());
            // Your own certificate for HOST, from its files: ready once they
            // have been read, whatever they hold, as a pair that cannot be
            // served is said in the log.
            let began = self.clock.now();
            let count = |copied: bool| count_run(set.job(), self.clock.as_ref(), began, copied);
            if set == Set::PrimaryHost && self.settings.own_certificate {
                let copied = self.copy_own_certificate().await;
                count(copied.as_ref().is_ok_and(|copied| copied.certificates > 0));
                if let Err(error) = copied {
                    self.say(
                        LogLevel::Error,
                        &format!("Could not copy your own certificate for HOST to disk: {error}. Trying again in a minute."),
                    );
                }
                self.mark_copied(set);
                self.clock.sleep(interval).await;
                continue;
            }
            if set == Set::PrimaryHost && !self.settings.provision_ssl {
                // Nothing to copy: SSL is not provisioned for the primary host.
                self.mark_copied(set);
                return Ok(());
            }
            let copied = self.copy_set(set).await;
            count(copied.as_ref().is_ok_and(|c| c.write_failures == 0));
            match copied {
                Ok(copied) => {
                    let first = {
                        let mut state = self.state.lock();
                        state.app_answered = true;
                        state.refusal = None;
                        !state.copies.has_copied(set.index())
                    };
                    if copied.write_failures > 0 {
                        let retry = if self.has_copied(set) {
                            interval
                        } else {
                            FIRST_COPY_RETRY
                        };
                        self.say(
                            LogLevel::Error,
                            &format!(
                                "Copied {} from the app with {}: {}, {} written. Trying again in {} seconds.",
                                set.description(),
                                counted(copied.write_failures, "write failure", "write failures"),
                                counted(copied.certificates, "certificate", "certificates"),
                                counted(copied.files_written, "file", "files"),
                                retry.as_secs()
                            ),
                        );
                    } else {
                        // Once, and whenever something changed: not on every unchanged answer.
                        if first || copied.files_written > 0 {
                            self.say(
                                LogLevel::Info,
                                &format!(
                                    "Copied {} from the app: {}, {} written.",
                                    set.description(),
                                    counted(copied.certificates, "certificate", "certificates"),
                                    counted(copied.files_written, "file", "files")
                                ),
                            );
                        }
                        self.mark_copied(set);
                    }
                }
                Err(CopyError::FallBack(message)) => return Err(CopyError::FallBack(message)),
                Err(error) => {
                    if let CopyError::Refused(message) = &error {
                        let mut state = self.state.lock();
                        state.refusal = Some(message.clone());
                        let grace_over = state.copies.started_at().is_some_and(|started| {
                            self.clock.now().saturating_duration_since(started) >= FIRST_COPY_GRACE
                        });
                        if !state.app_answered && grace_over {
                            return Err(CopyError::FallBack(format!(
                                "{message}, and still did {} minutes after the first copy began",
                                FIRST_COPY_GRACE.as_secs() / 60
                            )));
                        }
                    }
                    let retry = if self.has_copied(set) {
                        interval
                    } else {
                        FIRST_COPY_RETRY
                    };
                    self.say(
                        LogLevel::Error,
                        &format!(
                            "Could not copy {} from the app to disk: {}. Trying again in {} seconds.",
                            set.description(),
                            error.message(),
                            retry.as_secs()
                        ),
                    );
                }
            }
            let wait = if self.has_copied(set) {
                interval
            } else {
                FIRST_COPY_RETRY
            };
            self.clock.sleep(wait).await;
        }
    }

    /// Copies both sets for as long as this runs; returns only with
    /// [`CopyError::FallBack`]. A set with nothing to copy returns at once,
    /// and the custom domains are copied for as long as this runs.
    pub async fn keep_copying_all(&self) -> CopyError {
        tokio::select! {
            Err(error) = self.keep_copying(Set::PrimaryHost) => error,
            Err(error) = self.keep_copying(Set::CustomDomains) => error,
        }
    }

    /// `--once`: each set copied once. 0 when both were, 1 when one was not;
    /// fails when the app refuses or cannot be asked.
    pub async fn copy_once(&self) -> Result<i32, CopyError> {
        let mut status = 0;
        for set in Set::ALL {
            if set == Set::PrimaryHost && self.settings.own_certificate {
                match self.copy_own_certificate().await {
                    Ok(copied) if copied.certificates > 0 => {}
                    Ok(_) => status = 1,
                    Err(error) => {
                        self.say(
                            LogLevel::Error,
                            &format!("Could not copy your own certificate for HOST: {error}."),
                        );
                        status = 1;
                    }
                }
                continue;
            }
            if set == Set::PrimaryHost && !self.settings.provision_ssl {
                self.say(
                    LogLevel::Info,
                    &format!(
                        "Not copying {}: PROVISION_SSL is not true.",
                        set.description()
                    ),
                );
                continue;
            }
            match self.copy_set(set).await {
                Ok(copied) if copied.write_failures > 0 => {
                    self.say(
                        LogLevel::Error,
                        &format!(
                            "Copied {} from the app with {}: {}, {} written.",
                            set.description(),
                            counted(copied.write_failures, "write failure", "write failures"),
                            counted(copied.certificates, "certificate", "certificates"),
                            counted(copied.files_written, "file", "files")
                        ),
                    );
                    status = 1;
                }
                Ok(copied) => self.say(
                    LogLevel::Info,
                    &format!(
                        "Copied {} from the app: {}, {} written.",
                        set.description(),
                        counted(copied.certificates, "certificate", "certificates"),
                        counted(copied.files_written, "file", "files")
                    ),
                ),
                Err(CopyError::Failed(error)) => {
                    self.say(
                        LogLevel::Error,
                        &format!(
                            "Could not copy {} from the app: {error}.",
                            set.description()
                        ),
                    );
                    status = 1;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(status)
    }

    /// `--once`, as run.sh's exit status reads it: 0 when both sets were
    /// copied, 1 when one was not, and the fall-back status when the app
    /// refuses or cannot be asked.
    pub async fn run_once(&self) -> i32 {
        match self.copy_once().await {
            Ok(status) => status,
            Err(error) => {
                self.say(
                    LogLevel::Error,
                    &format!(
                        "Cannot ask the app for the certificates: {}.",
                        error.message()
                    ),
                );
                crate::FALL_BACK_EXIT_STATUS
            }
        }
    }

    /// Copies for as long as this runs, from the start the status server
    /// answers: the fall-back status once the app cannot be asked.
    pub async fn run(&self) -> i32 {
        self.say(
            LogLevel::Info,
            &format!(
                "Copying the TLS certificates from the app at {}.",
                self.settings.certificates_url
            ),
        );
        let error = self.keep_copying_all().await;
        self.say(
            LogLevel::Error,
            &format!(
                "Cannot ask the app for the certificates: {}. The ingress copies them from the database instead.",
                error.message()
            ),
        );
        crate::FALL_BACK_EXIT_STATUS
    }
}

#[async_trait]
impl Readiness for FromApp {
    /// Why this ingress is not ready yet: nginx, then the first copies.
    async fn problem(&self) -> Option<String> {
        if let Some(problem) = nginx_problem(&self.paths.pid_file).await {
            return Some(problem);
        }
        let mut state = self.state.lock();
        let refusal = state.refusal.clone().filter(|_| !state.app_answered);
        state
            .copies
            .problem(self.clock.now(), refusal.as_deref(), self.log.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_written_as_javascript_writes_them() {
        assert_eq!(domain_shown(&json!(null)), "null");
        assert_eq!(domain_shown(&json!(false)), "false");
        assert_eq!(domain_shown(&json!(0)), "0");
        assert_eq!(domain_shown(&json!("")), "");
        assert_eq!(domain_shown(&json!(7)), "undefined");
        assert_eq!(domain_shown(&json!(true)), "undefined");
        assert_eq!(domain_shown(&json!("x")), "undefined");
        assert_eq!(domain_shown(&json!([1])), "undefined");
        assert_eq!(domain_shown(&json!({"domain": "a.com"})), "a.com");
        assert_eq!(
            domain_shown(&json!({"domain": [1, null, "b", [2, 3]]})),
            "1,,b,2,3"
        );
        assert_eq!(
            domain_shown(&json!({"domain": {"x": 1}})),
            "[object Object]"
        );
        assert_eq!(domain_shown(&json!({"domain": 1.5})), "1.5");
        assert_eq!(domain_shown(&json!({"domain": true})), "true");
        assert_eq!(domain_shown(&json!({"domain": null})), "null");
    }

    #[test]
    fn a_domain_names_files_when_it_is_lower_case_labels() {
        assert!(can_name_files("status.acme.com"));
        assert!(can_name_files("a_b-c.d"));
        assert!(!can_name_files(""));
        assert!(!can_name_files("Status.acme.com"));
        assert!(!can_name_files("../etc"));
        assert!(!can_name_files(".hidden"));
        assert!(!can_name_files("a..b"));
        assert!(!can_name_files(&"a".repeat(254)));
        assert!(can_name_files(&"a".repeat(253)));
    }
}
