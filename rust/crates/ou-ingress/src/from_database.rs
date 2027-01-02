//! THE INGRESS'S TLS CERTIFICATES, FROM THE DATABASE (#12140), as
//! the Node.js sidecar's `Index.ts` and its jobs copied them: run.sh starts this when
//! the copy from the app ([`crate::from_app`]) cannot ask the app, and it runs
//! for as long as the container does.
//!
//! It answers the status checks at once, then connects to PostgreSQL until it
//! can (nginx keeps serving the certificates on disk meanwhile), then copies
//! the certificates with three jobs, each run as it starts and on its
//! schedule, as Common's `BasicCron` runs them:
//!   - `CoreSSL:WritePrimaryHostCertificateToDisk`, every minute: the primary
//!     host's Let's Encrypt certificate, or your own certificate for HOST;
//!     nginx is configured for it and reloaded when it changes;
//!   - `StatusPageCerts:WriteAcmeCertsToDisk`, every fifteen minutes (every
//!     minute in development): the custom domains' Let's Encrypt
//!     certificates, but for the domains served with an uploaded one;
//!   - `StatusPageCerts:WriteCustomCertsToDisk`, as often: the certificates
//!     the custom domains' owners uploaded.
//!
//! Until a job's first copy is done, it is tried again every
//! [`FIRST_COPY_RETRY`] (`CertificateSync`), and readiness waits for each
//! job's first copy ([`crate::readiness`]).

use std::collections::BTreeSet;
use std::future::Future;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, DurationRound, Timelike, Utc};
use ou_admin::certificates::{
    is_internal_record_domain, AcmeCertificateBatches, CertificateRows, CustomDomainKind,
};
use ou_admin::ingress_certificates::{is_valid_domain, strip_port};
use ou_admin::text::js_trim;
use parking_lot::Mutex;
use tokio::sync::watch;

use crate::files::{
    canonicalize_pem_for_nginx, ensure_private, node_error, write_atomically, write_if_changed,
    KeyOwner,
};
use crate::host_certificate::{
    self, fix_of, where_of, HostCertificateRead, Level, SERVER_CERTS_FOLDER,
};
use crate::nginx::{
    check_and_reload_arguments, ensure_log_files, names_certificate, rendering_environment,
    run_inheriting, run_script, CommandFailure,
};
use crate::own_telemetry::count_run;
use crate::readiness::{nginx_problem, FirstCopies};
use crate::status::Readiness;
use crate::{Clock, Env, Log, LogLevel, Paths, FIRST_COPY_RETRY};

/// How long to wait before each try to connect to PostgreSQL again, in
/// seconds: the last one again and again after the others.
pub const CONNECT_RETRY_DELAYS_SECONDS: [u64; 5] = [5, 10, 20, 40, 60];

/// A failure PostgreSQL's starting explains is a warning in the first rounds.
pub const STARTUP_TRANSIENT_WARN_ROUNDS: usize = 3;

/// ...and in the first minute.
pub const STARTUP_TRANSIENT_WARN_WINDOW: Duration = Duration::from_secs(60);

/// How many Let's Encrypt certificates are read at a time.
pub const ACME_CERTIFICATES_PER_BATCH: i64 = 500;

/// The folder the custom domains' certificates are written to.
const CUSTOM_DOMAINS_FOLDER: &str = "StatusPageCerts";

/// A job that copies certificates from the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Job {
    /// The primary host's certificate.
    PrimaryHost,
    /// The custom domains' Let's Encrypt certificates.
    LetsEncrypt,
    /// The custom domains' uploaded certificates.
    Uploaded,
}

impl Job {
    /// Every job, as readiness waits for them.
    pub const ALL: [Self; 3] = [Self::PrimaryHost, Self::LetsEncrypt, Self::Uploaded];

    /// The job's name, as `BasicCron` says it.
    pub fn name(self) -> &'static str {
        match self {
            Self::PrimaryHost => "CoreSSL:WritePrimaryHostCertificateToDisk",
            Self::LetsEncrypt => "StatusPageCerts:WriteAcmeCertsToDisk",
            Self::Uploaded => "StatusPageCerts:WriteCustomCertsToDisk",
        }
    }

    /// What it copies, as the log says it.
    pub fn description(self) -> &'static str {
        match self {
            Self::PrimaryHost => "the primary host's certificate",
            Self::LetsEncrypt => "the custom domains' Let's Encrypt certificates",
            Self::Uploaded => "the custom domains' uploaded certificates",
        }
    }

    /// How often it runs: every minute for the primary host; every fifteen
    /// minutes for the custom domains, every minute in development.
    pub fn every(self, env: &Env) -> Duration {
        match self {
            Self::PrimaryHost => Duration::from_secs(60),
            Self::LetsEncrypt | Self::Uploaded => crate::custom_domains_every(env),
        }
    }

    fn index(self) -> usize {
        match self {
            Self::PrimaryHost => 0,
            Self::LetsEncrypt => 1,
            Self::Uploaded => 2,
        }
    }
}

/// The first time after `after` a job that runs `every` minute or fifteen
/// minutes is due, as node-cron's `* * * * *` and `*/15 * * * *` fall due: at
/// the top of a minute that is a multiple of them.
pub fn next_due(after: DateTime<Utc>, every: Duration) -> DateTime<Utc> {
    let minutes = (every.as_secs() / 60).clamp(1, 60);
    let minute = ChronoDuration::minutes(1);
    let mut due = after.duration_trunc(minute).unwrap_or(after) + minute;
    while u64::from(due.minute()) % minutes != 0 {
        due += minute;
    }
    due
}

/// Whether PostgreSQL's failure to connect is one its starting, or its
/// being recreated, explains (`DatastoreFailures.isTransientStartupFailure`):
/// refused, out of reach or too slow, its host not found yet, still
/// starting, or too many connections.
pub fn is_transient_startup_failure(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Database(database) => {
            let code = database
                .code()
                .map(|code| code.to_string())
                .unwrap_or_default();
            match code.as_str() {
                "57P03" | "53300" | "57P01" | "57P02" => true,
                "28P01" | "28000" | "3D000" | "53100" => false,
                // Class 08, connection exception: out of reach, unless its
                // message says otherwise.
                class08 if class08.len() == 5 && class08.starts_with("08") => {
                    transient_by_message(database.message()).unwrap_or(true)
                }
                _ => transient_by_message(database.message()).unwrap_or(false),
            }
        }
        sqlx::Error::Io(io) => {
            matches!(
                io.kind(),
                ErrorKind::ConnectionRefused
                    | ErrorKind::ConnectionReset
                    | ErrorKind::ConnectionAborted
                    | ErrorKind::BrokenPipe
                    | ErrorKind::TimedOut
                    | ErrorKind::HostUnreachable
                    | ErrorKind::NetworkUnreachable
                    | ErrorKind::NotConnected
            ) || transient_by_message(&io.to_string()).unwrap_or(false)
        }
        sqlx::Error::PoolTimedOut => true,
        sqlx::Error::Tls(_) => false,
        other => transient_by_message(&other.to_string()).unwrap_or(false),
    }
}

/// Whether a failure its message names is one waiting explains, as
/// `DatastoreFailure`'s message patterns place it, in their order; `None`
/// when no pattern places it.
fn transient_by_message(message: &str) -> Option<bool> {
    let lower = message.to_lowercase();
    let any = |words: &[&str]| words.iter().any(|word| lower.contains(word));
    let patterns: [(bool, bool); 15] = [
        // Authentication.
        (
            message.starts_with("WRONGPASS")
                || message.starts_with("NOAUTH")
                || any(&[
                    "invalid password",
                    "invalid username-password pair",
                    "authentication failed",
                    "no pg_hba.conf entry",
                ]),
            false,
        ),
        (message.starts_with("LOADING"), true),
        (message.starts_with("MISCONF"), false),
        (
            any(&["no space left on device", "could not extend file"]),
            false,
        ),
        (message.starts_with("MASTERDOWN"), true),
        (
            any(&[
                "the database system is starting up",
                "the database system is not yet accepting connections",
                "the database system is in recovery mode",
            ]),
            true,
        ),
        (
            any(&[
                "max number of clients reached",
                "too many clients",
                "too many connections",
                "no more connections allowed",
                "remaining connection slots are reserved",
            ]),
            true,
        ),
        (
            (lower.contains("database \"") && lower.contains("\" does not exist"))
                || lower.contains("db index is out of range"),
            false,
        ),
        (lower.contains("all sentinels are unreachable"), true),
        (
            any(&[
                "certificate",
                "does not support ssl",
                "ssl is not enabled",
                "wrong version number",
                "secure tls connection",
                "tls handshake",
                "ssl3_get_record",
                "tlsv1 alert",
            ]),
            false,
        ),
        (
            any(&[
                "server login has been failing",
                "pgbouncer cannot connect to server",
                "server conn crashed",
            ]),
            true,
        ),
        (
            any(&[
                "connection terminated",
                "connection ended unexpectedly",
                "server closed the connection unexpectedly",
                "connection is closed",
                "socket hang up",
                "socket closed",
            ]),
            true,
        ),
        (
            any(&[
                "timeout expired",
                "timeout exceeded when trying to connect",
                "connection timeout",
                "timed out",
            ]) || lower.trim_end_matches('.') == "timeout error",
            true,
        ),
        (
            lower.contains("econnrefused") || lower.contains("connection refused"),
            true,
        ),
        // The host's name is not known (yet): getaddrinfo's ENOTFOUND, as
        // Rust's resolver says it too.
        (
            lower.contains("enotfound") || lower.contains("failed to lookup address"),
            true,
        ),
    ];
    patterns
        .iter()
        .find(|(matches, _)| *matches)
        .map(|(_, transient)| *transient)
}

/// What a copy did: copied whole, or not read whole and to be tried again.
type Copy = Result<bool, String>;

/// What `CertificateSync` kept between copies.
#[derive(Debug)]
struct Sync {
    copies: FirstCopies,
    copying: [bool; 3],
}

/// The certificates' copies from the database (`Index.ts` and its jobs).
#[derive(Debug)]
pub struct FromDatabase {
    rows: Arc<dyn CertificateRows>,
    paths: Paths,
    env: Env,
    log: Arc<dyn Log>,
    clock: Arc<dyn Clock>,
    owner: Arc<dyn KeyOwner>,
    sync: Mutex<Sync>,
    own_certificate_problem: Mutex<Option<String>>,
}

/// How a job's run started: its own runs say their failures as `BasicCron`
/// does, a retry as `CertificateSync` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Started {
    Startup,
    Due,
    Retry,
}

impl FromDatabase {
    /// Copies from `rows`, writing where `paths` say, as `env` sets HOST,
    /// `PROVISION_SSL` and your own certificate for HOST.
    pub fn new(
        rows: Arc<dyn CertificateRows>,
        paths: Paths,
        env: Env,
        log: Arc<dyn Log>,
        clock: Arc<dyn Clock>,
        owner: Arc<dyn KeyOwner>,
    ) -> Self {
        let descriptions = Job::ALL.iter().map(|job| job.description()).collect();
        Self {
            rows,
            paths,
            env,
            log,
            clock,
            owner,
            sync: Mutex::new(Sync {
                copies: FirstCopies::new(descriptions, "database", "The jobs keep trying."),
                copying: [false; 3],
            }),
            own_certificate_problem: Mutex::new(None),
        }
    }

    fn say(&self, level: LogLevel, message: &str) {
        self.log.say(level, message);
    }

    /// `PROVISION_SSL`, as `ProvisionSsl` reads it: `true` exactly as
    /// written. Anything but `true` or `false` is said once, at start.
    pub fn provision_ssl(&self) -> bool {
        self.env.get("PROVISION_SSL").map(String::as_str) == Some("true")
    }

    /// What the environment holds that Node would refuse, said as it says it.
    pub fn say_refused_settings(&self) {
        let Some(raw) = self.env.get("PROVISION_SSL") else {
            return;
        };
        if js_trim(raw).is_empty() || raw == "true" || raw == "false" {
            return;
        }
        self.say(
            LogLevel::Warn,
            &format!("Invalid environment variable PROVISION_SSL=\"{raw}\" (expected true or false, exactly as written). Falling back to default false. Set PROVISION_SSL=true or PROVISION_SSL=false."),
        );
    }

    /// Connects with `connect` until it can, waiting between tries as
    /// `PostgresConnection.connectUntilConnected` did: whether it did, or
    /// stopped waiting because `stopping` said so.
    pub async fn connect_until_connected<F, Fut>(
        &self,
        mut connect: F,
        stopping: &mut watch::Receiver<bool>,
    ) -> bool
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = Result<(), sqlx::Error>>,
    {
        let started_at = self.clock.now();
        let mut failed_rounds = 0_usize;
        loop {
            let error = match connect().await {
                Ok(()) => {
                    if failed_rounds > 0 {
                        self.say(
                            LogLevel::Info,
                            &format!(
                                "The certificate sidecar connected to PostgreSQL after {failed_rounds} failed {}.",
                                if failed_rounds == 1 { "round" } else { "rounds" }
                            ),
                        );
                    }
                    return true;
                }
                Err(error) => error,
            };
            if *stopping.borrow() {
                self.say(
                    LogLevel::Info,
                    "The certificate sidecar stopped waiting for PostgreSQL: shutting down.",
                );
                return false;
            }
            let delay = CONNECT_RETRY_DELAYS_SECONDS
                [failed_rounds.min(CONNECT_RETRY_DELAYS_SECONDS.len() - 1)];
            let within_grace = is_transient_startup_failure(&error)
                && failed_rounds < STARTUP_TRANSIENT_WARN_ROUNDS
                && self.clock.now().saturating_duration_since(started_at)
                    < STARTUP_TRANSIENT_WARN_WINDOW;
            let message = format!(
                "The certificate sidecar could not connect to PostgreSQL. It tries again in {delay} seconds. nginx keeps serving with the certificates on disk."
            );
            self.say(
                if within_grace {
                    LogLevel::Warn
                } else {
                    LogLevel::Error
                },
                &message,
            );
            tokio::select! {
                () = self.clock.sleep(Duration::from_secs(delay)) => {}
                _ = stopping.wait_for(|stop| *stop) => {
                    self.say(LogLevel::Info, "The certificate sidecar stopped waiting for PostgreSQL: shutting down.");
                    return false;
                }
            }
            failed_rounds += 1;
        }
    }

    /// The folder a set of files is written to.
    fn folder(&self, name: &str) -> PathBuf {
        self.paths.certificates_directory.join(name)
    }

    /// nginx serves the primary host's certificate, as
    /// `NginxConfigurator.ensurePrimarySslConfigured` had it, in its words.
    pub async fn ensure_primary_ssl_configured(
        &self,
        hostname: &str,
        force_reload: bool,
    ) -> Result<(), String> {
        let host = js_trim(hostname).to_lowercase();
        if host.is_empty() {
            self.say(
                LogLevel::Warn,
                "[NginxConfigurator] Cannot configure SSL because hostname is empty.",
            );
            return Ok(());
        }
        if !tokio::fs::try_exists(&self.paths.default_conf_path)
            .await
            .unwrap_or(false)
        {
            self.say(
                LogLevel::Debug,
                &format!(
                    "[NginxConfigurator] Unable to read {}; regenerating configuration.",
                    self.paths.default_conf_path.display()
                ),
            );
        }
        let should_refresh = !names_certificate(&self.paths, &host).await;
        if !force_reload && !should_refresh {
            return Ok(());
        }
        let environment = rendering_environment(&self.env, &host);
        let reloaded = self
            .refresh_and_reload(&host, should_refresh, &environment)
            .await;
        if let Err(error) = &reloaded {
            self.say(
                LogLevel::Error,
                "[NginxConfigurator] Failed to reload nginx after certificate update.",
            );
            self.say(LogLevel::Error, error);
        }
        reloaded
    }

    async fn refresh_and_reload(
        &self,
        host: &str,
        should_refresh: bool,
        environment: &Env,
    ) -> Result<(), String> {
        if should_refresh {
            let script = &self.paths.envsubst_script;
            let ran = run_script(script, &[], environment).await;
            if let Some(failure) = ran.failure {
                // As Exec.executeCommand says it.
                let message = match failure {
                    CommandFailure::Spawn(code) => format!("spawn {} {code}", script.display()),
                    _ => format!("Command failed: {}\n{}", script.display(), ran.stderr),
                };
                self.say(
                    LogLevel::Error,
                    &format!("Error executing command: {}", script.display()),
                );
                self.say(LogLevel::Error, &message);
                self.say(LogLevel::Error, &ran.stdout);
                if !ran.stderr.is_empty() {
                    self.say(LogLevel::Error, &ran.stderr);
                }
                return Err(message);
            }
        }
        if let Err(error) = ensure_log_files(&self.paths).await {
            self.say(
                LogLevel::Error,
                "[NginxConfigurator] Failed to ensure nginx log files exist before reload.",
            );
            self.say(LogLevel::Error, &error);
            return Err(error);
        }
        for args in check_and_reload_arguments(&self.paths) {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let shown = format!("{} {}", self.paths.nginx.display(), args.join(" "));
            // As Exec.executeCommandInheritStdio says it.
            match run_inheriting(&self.paths.nginx, &args, environment).await {
                Ok(()) => {}
                Err(CommandFailure::Spawn(code)) => {
                    let message = format!("spawn {} {code}", self.paths.nginx.display());
                    self.say(
                        LogLevel::Error,
                        &format!("Error executing command: {shown}"),
                    );
                    self.say(LogLevel::Error, &message);
                    return Err(message);
                }
                Err(failure) => {
                    let code = match failure {
                        CommandFailure::Status(code) => code.to_string(),
                        _ => "unknown".to_string(),
                    };
                    let message = format!("Command failed: {shown} (exit code {code})");
                    self.say(LogLevel::Error, &message);
                    return Err(message);
                }
            }
        }
        self.say(
            LogLevel::Info,
            &format!("[NginxConfigurator] Reloaded nginx after updating certificate for {host}."),
        );
        Ok(())
    }

    /// `CoreSSL:WritePrimaryHostCertificateToDisk`: the primary host's
    /// certificate, or your own certificate for HOST.
    pub async fn write_primary_host_certificate(&self) -> Copy {
        let job = Job::PrimaryHost.name();
        if let Some(read) = host_certificate::read_in_ingress(&self.env, self.clock.wall()) {
            self.write_own_certificate(read).await?;
            return Ok(true);
        }
        if !self.provision_ssl() {
            self.say(
                LogLevel::Debug,
                &format!("{job}: SSL provisioning disabled; skipping write."),
            );
            return Ok(true);
        }
        let host = self.env.get("HOST").map_or("", String::as_str);
        let hostname = strip_port(&js_trim(host).to_lowercase()).to_string();
        if hostname.is_empty() {
            self.say(
                LogLevel::Warn,
                &format!("{job}: HOST environment variable is empty; cannot write certificate."),
            );
            return Ok(true);
        }
        if !is_valid_domain(&hostname) {
            self.say(
                LogLevel::Warn,
                &format!("{job}: HOST \"{hostname}\" is not a valid domain; skipping write."),
            );
            return Ok(true);
        }
        let row = self
            .rows
            .acme_certificate_of(&hostname)
            .await
            .map_err(|error| error.to_string())?;
        let pair = row.and_then(|row| {
            let certificate = row.certificate.filter(|text| !text.is_empty())?;
            let key = row.key.filter(|text| !text.is_empty())?;
            Some((certificate, key))
        });
        let Some((certificate, key)) = pair else {
            self.say(
                LogLevel::Debug,
                &format!(
                    "{job}: certificate data not yet available for {hostname}; will retry later."
                ),
            );
            return Ok(true);
        };
        let directory = self.folder(SERVER_CERTS_FOLDER);
        std::fs::create_dir_all(&directory)
            .map_err(|error| node_error(&error, "mkdir", &directory))?;
        let certificate_path = directory.join(format!("{hostname}.crt"));
        let key_path = directory.join(format!("{hostname}.key"));
        let read = |path: &PathBuf| -> Result<Option<String>, String> {
            match std::fs::read(path) {
                Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(node_error(&error, "open", path)),
            }
        };
        let changed = read(&certificate_path)?.as_deref() != Some(certificate.as_str())
            || read(&key_path)?.as_deref() != Some(key.as_str());
        if !changed {
            ensure_private(&key_path, self.owner.as_ref());
            self.say(
                LogLevel::Debug,
                &format!(
                    "{job}: certificate for {hostname} already up to date; no changes written."
                ),
            );
            if let Err(error) = self.ensure_primary_ssl_configured(&hostname, false).await {
                self.say(
                    LogLevel::Error,
                    &format!("{job}: failed to ensure nginx configuration for {hostname} while certificate unchanged."),
                );
                self.say(LogLevel::Error, &error);
            }
            return Ok(true);
        }
        for (path, content, is_private_key) in [
            (&certificate_path, &certificate, false),
            (&key_path, &key, true),
        ] {
            write_atomically(path, content, is_private_key, self.owner.as_ref())
                .map_err(|error| error.to_string())?;
        }
        self.say(
            LogLevel::Debug,
            &format!("{job}: wrote certificate for {hostname} to disk."),
        );
        if let Err(error) = self.ensure_primary_ssl_configured(&hostname, true).await {
            self.say(
                LogLevel::Error,
                &format!("{job}: failed to reload nginx after writing certificate for {hostname}."),
            );
            self.say(LogLevel::Error, &error);
        }
        Ok(true)
    }

    /// Your own certificate for HOST, copied from its files as `read` read
    /// them (`writeOwnCertificate`).
    async fn write_own_certificate(&self, read: HostCertificateRead) -> Result<(), String> {
        let job = Job::PrimaryHost.name();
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
            let mut said = self.own_certificate_problem.lock();
            if said.as_deref() != Some(problem.as_str()) {
                self.say(
                    LogLevel::Error,
                    &format!("{job}: Not serving your own certificate for HOST: {problem} Until it can be served, HOST keeps the certificate it has, and the files are read again every minute."),
                );
                *said = Some(problem);
            }
            return Ok(());
        };
        *self.own_certificate_problem.lock() = None;
        let directory = self.folder(SERVER_CERTS_FOLDER);
        std::fs::create_dir_all(&directory)
            .map_err(|error| node_error(&error, "mkdir", &directory))?;
        let mut changed = false;
        for (extension, content, is_private_key) in
            [("crt", certificate, false), ("key", key, true)]
        {
            let path = directory.join(format!("{}.{extension}", read.hostname));
            changed |= write_if_changed(&path, content, is_private_key, self.owner.as_ref())
                .map_err(|error| error.to_string())?;
        }
        if changed {
            for entry in &read.findings {
                self.say(LogLevel::Info, &format!("{job}: {}", entry.message));
            }
        }
        if let Err(error) = self
            .ensure_primary_ssl_configured(&read.hostname, changed)
            .await
        {
            self.say(
                LogLevel::Error,
                &format!(
                    "{job}: failed to reload nginx for your own certificate of {}.",
                    read.hostname
                ),
            );
            self.say(LogLevel::Error, &error);
        }
        Ok(())
    }

    /// The domains served with the certificate their owners uploaded, or
    /// `None` when they cannot be read (`getDomainsWithUploadedCertificates`).
    async fn domains_with_uploaded_certificates(&self) -> Option<BTreeSet<String>> {
        let mut domains = BTreeSet::new();
        for kind in CustomDomainKind::ALL {
            match self.rows.uploaded_certificate_domains(kind).await {
                Ok(names) => domains.extend(
                    names
                        .iter()
                        .map(|name| js_trim(name.as_deref().unwrap_or("")).to_lowercase())
                        .filter(|name| !name.is_empty()),
                ),
                Err(error) => {
                    self.say(
                        LogLevel::Error,
                        "Could not read which domains use an uploaded certificate; writing every Let's Encrypt certificate",
                    );
                    self.say(LogLevel::Error, &error.to_string());
                    return None;
                }
            }
        }
        Some(domains)
    }

    /// Writes a custom domain's two files, as the jobs do: how many changed.
    /// A domain that would write outside the folder, or a hidden file, is
    /// not written.
    fn write_custom_domain(
        &self,
        domain: &str,
        certificate: &str,
        key: &str,
    ) -> Result<bool, String> {
        if domain.contains('/') || domain.contains('\0') || domain.starts_with('.') {
            return Err(format!(
                "its domain {} cannot name a file",
                serde_json::to_string(domain).unwrap_or_default()
            ));
        }
        let directory = self.folder(CUSTOM_DOMAINS_FOLDER);
        let certificate = canonicalize_pem_for_nginx(certificate);
        let key = canonicalize_pem_for_nginx(key);
        let mut changed = false;
        for (extension, content, is_private_key) in [
            ("crt", certificate.as_ref(), false),
            ("key", key.as_ref(), true),
        ] {
            let path = directory.join(format!("{domain}.{extension}"));
            changed |= write_if_changed(&path, content, is_private_key, self.owner.as_ref())
                .map_err(|error| error.to_string())?;
        }
        Ok(changed)
    }

    fn ensure_custom_domains_folder(&self) {
        let directory = self.folder(CUSTOM_DOMAINS_FOLDER);
        if let Err(error) = std::fs::create_dir_all(&directory) {
            self.say(LogLevel::Error, "Create directory err");
            self.say(LogLevel::Error, &node_error(&error, "mkdir", &directory));
        }
    }

    /// `StatusPageCerts:WriteAcmeCertsToDisk`: the custom domains' Let's
    /// Encrypt certificates, but for those served with an uploaded one
    /// (`writeAllCertificates`).
    pub async fn write_lets_encrypt_certificates(&self) -> Copy {
        let uploaded = self.domains_with_uploaded_certificates().await;
        let mut ensured_folder = false;
        let mut batches =
            AcmeCertificateBatches::new(self.rows.as_ref(), ACME_CERTIFICATES_PER_BATCH);
        while let Some(batch) = batches
            .next_batch()
            .await
            .map_err(|error| error.to_string())?
        {
            for row in batch {
                let domain = js_trim(row.domain.as_deref().unwrap_or("")).to_lowercase();
                if domain.is_empty() || is_internal_record_domain(&domain) {
                    continue;
                }
                if uploaded
                    .as_ref()
                    .is_some_and(|uploaded| uploaded.contains(&domain))
                {
                    self.say(
                        LogLevel::Debug,
                        &format!("Not writing the Let's Encrypt certificate of {domain}: it is served with the certificate its owner uploaded"),
                    );
                    continue;
                }
                let certificate = row.certificate.unwrap_or_default();
                let key = row.key.unwrap_or_default();
                if certificate.is_empty() || key.is_empty() {
                    self.say(
                        LogLevel::Error,
                        &format!("Not writing the Let's Encrypt certificate of {domain}: its certificate or private key could not be read. Check that ENCRYPTION_SECRET is the one it was stored with."),
                    );
                    continue;
                }
                if !ensured_folder {
                    ensured_folder = true;
                    self.ensure_custom_domains_folder();
                }
                match self.write_custom_domain(&domain, &certificate, &key) {
                    Ok(true) => self.say(
                        LogLevel::Debug,
                        &format!("Wrote custom certs to disk for domain: {domain}"),
                    ),
                    Ok(false) => {}
                    Err(error) => {
                        self.say(
                            LogLevel::Error,
                            &format!("Could not write the Let's Encrypt certificate of {domain}"),
                        );
                        self.say(LogLevel::Error, &error);
                    }
                }
            }
        }
        Ok(true)
    }

    /// `StatusPageCerts:WriteCustomCertsToDisk`: the certificates the custom
    /// domains' owners uploaded, the status pages', the dashboards' and the
    /// forms' (`writeAllUploadedCertificates`). Copied whole only when each
    /// kind could be read.
    pub async fn write_uploaded_certificates(&self) -> Copy {
        let mut every_kind_read = true;
        for kind in CustomDomainKind::ALL {
            every_kind_read &= self.write_uploaded_certificates_of(kind).await;
        }
        Ok(every_kind_read)
    }

    async fn write_uploaded_certificates_of(&self, kind: CustomDomainKind) -> bool {
        let certificates = match self.rows.uploaded_certificates(kind).await {
            Ok(certificates) => certificates,
            Err(error) => {
                self.say(
                    LogLevel::Error,
                    &format!(
                        "Could not read the uploaded certificates of {} domains",
                        kind.words()
                    ),
                );
                self.say(LogLevel::Error, &error.to_string());
                return false;
            }
        };
        if certificates.is_empty() {
            return true;
        }
        self.ensure_custom_domains_folder();
        for row in certificates {
            let domain = js_trim(row.full_domain.as_deref().unwrap_or("")).to_lowercase();
            if domain.is_empty() {
                continue;
            }
            let pair = row
                .certificate
                .filter(|text| !text.is_empty())
                .zip(row.key.filter(|text| !text.is_empty()));
            let Some((certificate, key)) = pair else {
                self.say(
                    LogLevel::Error,
                    &format!("Not writing the uploaded certificate of {domain}: its certificate or private key could not be read. Check that ENCRYPTION_SECRET is the one it was stored with."),
                );
                continue;
            };
            match self.write_custom_domain(&domain, &certificate, &key) {
                Ok(true) => self.say(
                    LogLevel::Debug,
                    &format!("Wrote custom certs to disk for domain: {domain}"),
                ),
                Ok(false) => {}
                Err(error) => {
                    self.say(
                        LogLevel::Error,
                        &format!("Could not write custom certs for domain: {domain}"),
                    );
                    self.say(LogLevel::Error, &error);
                }
            }
        }
        true
    }

    /// One copy of `job`.
    pub async fn copy(&self, job: Job) -> Copy {
        match job {
            Job::PrimaryHost => self.write_primary_host_certificate().await,
            Job::LetsEncrypt => self.write_lets_encrypt_certificates().await,
            Job::Uploaded => self.write_uploaded_certificates().await,
        }
    }

    /// Whether `job` has been copied once.
    pub fn has_copied(&self, job: Job) -> bool {
        self.sync.lock().copies.has_copied(job.index())
    }

    /// One run of `job`, as `CertificateSync.run` runs it: none while one
    /// runs; the first starts the readiness grace; a copy done whole counts
    /// for readiness. Fails as the copy did.
    pub async fn run_once(&self, job: Job) -> Result<(), String> {
        {
            let mut sync = self.sync.lock();
            if sync.copying[job.index()] {
                return Ok(());
            }
            sync.copies.begin(self.clock.now());
            sync.copying[job.index()] = true;
        }
        let began = self.clock.now();
        let copied = self.copy(job).await;
        count_run(
            job.name(),
            self.clock.as_ref(),
            began,
            matches!(copied, Ok(true)),
        );
        let mut sync = self.sync.lock();
        sync.copying[job.index()] = false;
        if matches!(copied, Ok(true)) && sync.copies.mark_copied(job.index()) {
            self.say(
                LogLevel::Info,
                "Every TLS certificate has been copied from the database to disk.",
            );
        }
        copied.map(|_| ())
    }

    /// A run of `job`, said as `BasicCron` and `CertificateSync` say it.
    async fn run(&self, job: Job, started: Started) {
        let name = job.name();
        match started {
            Started::Startup => {
                self.say(LogLevel::Debug, &format!("Job {name} - Start on Startup"))
            }
            Started::Due => self.say(LogLevel::Debug, &format!("Job {name} Start")),
            Started::Retry => {}
        }
        match (self.run_once(job).await, started) {
            (Ok(()), Started::Retry) => {}
            (Ok(()), _) => self.say(LogLevel::Debug, &format!("Job {name} End")),
            (Err(error), Started::Retry) => {
                self.say(
                    LogLevel::Error,
                    &format!(
                        "Could not copy {} from the database to disk. Trying again in {} seconds.",
                        job.description(),
                        FIRST_COPY_RETRY.as_secs()
                    ),
                );
                self.say(LogLevel::Error, &error);
            }
            (Err(error), _) => {
                self.say(LogLevel::Error, &format!("Job {name} failed"));
                self.say(LogLevel::Error, &error);
            }
        }
    }

    /// Runs `job` for as long as this runs: as it starts, whenever it falls
    /// due, and every [`FIRST_COPY_RETRY`] until its first copy is done. A
    /// time it falls due while its own run still runs is skipped, and said.
    pub async fn keep_copying(&self, job: Job) {
        let every = job.every(&self.env);
        let mut due = next_due(self.clock.wall(), every);
        let mut retry_at: Option<DateTime<Utc>> = None;
        let mut started = Started::Startup;
        loop {
            self.run(job, started).await;
            let now = self.clock.wall();
            while due <= now {
                if started == Started::Retry {
                    // CertificateSync.run returns at once while the retry runs.
                    self.say(LogLevel::Debug, &format!("Job {} Start", job.name()));
                    self.say(LogLevel::Debug, &format!("Job {} End", job.name()));
                } else {
                    self.say(
                        LogLevel::Warn,
                        &format!("Job {} is still running from a previous tick. Skipping overlapping run.", job.name()),
                    );
                }
                due = next_due(due, every);
            }
            if retry_at.is_none() && !self.has_copied(job) {
                retry_at =
                    Some(now + ChronoDuration::from_std(FIRST_COPY_RETRY).unwrap_or_default());
            }
            let wake = retry_at.map_or(due, |retry| retry.min(due));
            self.clock
                .sleep((wake - now).to_std().unwrap_or_default())
                .await;
            if retry_at == Some(wake) {
                retry_at = None;
                started = Started::Retry;
            } else {
                due = next_due(wake, every);
                started = Started::Due;
            }
        }
    }

    /// Runs the three jobs for as long as it is awaited, started as
    /// `Index.ts` started them. None of them ends.
    pub fn keep_copying_all(&self) -> impl Future<Output = ((), (), ())> + Send + '_ {
        futures::future::join3(
            self.keep_copying(Job::LetsEncrypt),
            self.keep_copying(Job::Uploaded),
            self.keep_copying(Job::PrimaryHost),
        )
    }
}

#[async_trait]
impl Readiness for FromDatabase {
    /// Why this ingress is not ready yet: nginx, then the jobs' first copies.
    async fn problem(&self) -> Option<String> {
        if let Some(problem) = nginx_problem(&self.paths.pid_file).await {
            return Some(problem);
        }
        let mut sync = self.sync.lock();
        sync.copies
            .problem(self.clock.now(), None, self.log.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn jobs_fall_due_at_the_top_of_their_minutes() {
        let at = |h, m, s| {
            Utc.with_ymd_and_hms(2026, 12, 13, h, m, s)
                .single()
                .unwrap_or_default()
        };
        let minute = Duration::from_secs(60);
        let quarter = Duration::from_secs(15 * 60);
        assert_eq!(next_due(at(10, 0, 0), minute), at(10, 1, 0));
        assert_eq!(next_due(at(10, 0, 59), minute), at(10, 1, 0));
        assert_eq!(next_due(at(10, 0, 0), quarter), at(10, 15, 0));
        assert_eq!(next_due(at(10, 14, 59), quarter), at(10, 15, 0));
        assert_eq!(next_due(at(10, 15, 0), quarter), at(10, 30, 0));
        assert_eq!(next_due(at(10, 50, 1), quarter), at(11, 0, 0));
        assert_eq!(
            next_due(at(23, 59, 30), minute),
            at(0, 0, 0) + ChronoDuration::days(1)
        );
    }

    #[test]
    fn failures_postgres_starting_explains_are_told_from_the_others() {
        let io = |kind| sqlx::Error::Io(std::io::Error::from(kind));
        assert!(is_transient_startup_failure(&io(
            std::io::ErrorKind::ConnectionRefused
        )));
        assert!(is_transient_startup_failure(&io(
            std::io::ErrorKind::TimedOut
        )));
        assert!(is_transient_startup_failure(&sqlx::Error::PoolTimedOut));
        assert!(is_transient_startup_failure(&sqlx::Error::Io(
            std::io::Error::other(
                "failed to lookup address information: Name or service not known"
            )
        )));
        assert!(!is_transient_startup_failure(&io(
            std::io::ErrorKind::PermissionDenied
        )));
        assert!(!is_transient_startup_failure(&sqlx::Error::Tls(
            "bad certificate".into()
        )));
        assert!(!is_transient_startup_failure(&sqlx::Error::Protocol(
            "something else".into()
        )));
        assert!(is_transient_startup_failure(&sqlx::Error::Protocol(
            "the database system is starting up".into()
        )));
        for (message, transient) in [
            ("WRONGPASS invalid username-password pair", false),
            (
                "password authentication failed for user \"postgres\"",
                false,
            ),
            ("LOADING Valkey is loading the dataset in memory", true),
            ("MISCONF Errors writing to disk", false),
            ("could not extend file: No space left on device", false),
            ("MASTERDOWN Link with MASTER is down", true),
            ("sorry, too many clients already", true),
            ("database \"oneuptimedb\" does not exist", false),
            ("All sentinels are unreachable", true),
            ("server does not support SSL, but SSL was required", false),
            ("pgbouncer cannot connect to server", true),
            ("Connection terminated unexpectedly", true),
            ("timeout expired", true),
            ("Timeout error.", true),
            ("connect ECONNREFUSED 127.0.0.1:5432", true),
            ("getaddrinfo ENOTFOUND postgres", true),
            ("nothing anyone knows", false),
        ] {
            assert_eq!(
                transient_by_message(message).unwrap_or(false),
                transient,
                "{message}"
            );
        }
    }
}
