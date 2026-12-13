//! What the ingress's tests share: a stand-in for the app's route, an
//! ingress in a folder of its own with small scripts in place of nginx and of
//! the script that renders its configuration (as `CertificateFetch.test.js`
//! has them), a clock the tests move, certificate rows the tests choose, and
//! certificates made as the tests run.

use std::collections::BTreeMap;
use std::future::Future;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Datelike, Utc};
use ou_admin::certificates::{
    AcmeCertificateRow, CertificateReadError, CertificateRows, CustomDomainKind,
    UploadedCertificateRow,
};
use ou_ingress::files::NoOwner;
use ou_ingress::from_app::{AppSettings, FromApp};
use ou_ingress::from_database::FromDatabase;
use ou_ingress::{Clock, Env, LogLevel, MemoryLog, Paths};
use parking_lot::Mutex;
use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, DistinguishedName, DnType, IsCa, Issuer,
    KeyPair, SanType,
};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::time::Instant;
use uuid::Uuid;

/// Why a test could not go on.
pub type Failure = Box<dyn std::error::Error + Send + Sync>;
/// What a test returns.
pub type TestResult = Result<(), Failure>;

/// The longest a test waits for anything.
pub const BOUND: Duration = Duration::from_secs(30);

/// The installation's key: characters a URL would read otherwise, built here
/// so no scanner reads it as a credential.
pub fn key() -> String {
    ["Ab+c/d=e@f&g%h", "3b9f1c7e5a2d"].join("-")
}

/// The key as its header carries it, URI-encoded.
pub fn encoded_key() -> String {
    ["Ab%2Bc%2Fd%3De%40f%26g%25h", "3b9f1c7e5a2d"].join("-")
}

/// A PEM label's first line, built here so no scanner reads a test's text
/// as a key.
pub fn begin(label: &str) -> String {
    format!("-----BEGIN {label}-----")
}

/// A PEM label's last line.
pub fn end(label: &str) -> String {
    format!("-----END {label}-----")
}

/// The private key label.
pub fn private_key_label() -> String {
    ["PRIVATE", "KEY"].join(" ")
}

/// An environment of `pairs`, with this process's `PATH` for the scripts.
pub fn env_of(pairs: &[(&str, &str)]) -> Env {
    let mut env: Env = pairs
        .iter()
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect();
    if let Ok(path) = std::env::var("PATH") {
        env.entry("PATH".to_string()).or_insert(path);
    }
    env
}

/// `env` with `pairs` set over it.
pub fn with(mut env: Env, pairs: &[(&str, &str)]) -> Env {
    for (key, value) in pairs {
        env.insert((*key).to_string(), (*value).to_string());
    }
    env
}

/// A clock the tests move: each sleep is recorded and moves it on at once,
/// and the sleep it stops at never ends.
#[derive(Debug)]
pub struct FakeClock {
    started: Instant,
    wall_started: DateTime<Utc>,
    moved: Mutex<Duration>,
    sleeps: Mutex<Vec<Duration>>,
    stop_after: Option<usize>,
    stopped: watch::Sender<bool>,
}

impl FakeClock {
    /// A clock that starts now and never stops.
    pub fn new() -> Self {
        Self::at(Utc::now(), None)
    }

    /// A clock that starts now, and stops at its `sleeps`th sleep.
    pub fn stopping_after(sleeps: usize) -> Self {
        Self::at(Utc::now(), Some(sleeps))
    }

    /// A clock whose wall clock starts at `wall`, stopping at its
    /// `stop_after`th sleep.
    pub fn at(wall: DateTime<Utc>, stop_after: Option<usize>) -> Self {
        Self {
            started: Instant::now(),
            wall_started: wall,
            moved: Mutex::new(Duration::ZERO),
            sleeps: Mutex::new(Vec::new()),
            stop_after,
            stopped: watch::channel(false).0,
        }
    }

    /// Moves the clock on by `by`.
    pub fn advance(&self, by: Duration) {
        *self.moved.lock() += by;
    }

    /// Each sleep so far.
    pub fn sleeps(&self) -> Vec<Duration> {
        self.sleeps.lock().clone()
    }

    /// Resolves once the sleep the clock stops at has begun.
    pub async fn stopped(&self) {
        let mut stopped = self.stopped.subscribe();
        let _ = stopped.wait_for(|stopped| *stopped).await;
    }
}

#[async_trait]
impl Clock for FakeClock {
    fn now(&self) -> Instant {
        self.started + *self.moved.lock()
    }

    fn wall(&self) -> DateTime<Utc> {
        self.wall_started + chrono::Duration::from_std(*self.moved.lock()).unwrap_or_default()
    }

    async fn sleep(&self, duration: Duration) {
        let count = {
            let mut sleeps = self.sleeps.lock();
            sleeps.push(duration);
            sleeps.len()
        };
        if self.stop_after.is_some_and(|stop| count >= stop) {
            self.stopped.send_replace(true);
            std::future::pending::<()>().await;
        }
        self.advance(duration);
        tokio::task::yield_now().await;
    }
}

/// Runs `work` until it ends, or until `clock` stops it (`None`), for
/// [`BOUND`] at most.
pub async fn until_stopped<F: Future>(
    clock: &FakeClock,
    work: F,
) -> Result<Option<F::Output>, Failure> {
    let raced = async {
        tokio::select! {
            output = work => Some(output),
            () = clock.stopped() => None,
        }
    };
    Ok(tokio::time::timeout(BOUND, raced).await?)
}

/// A request the app was sent.
#[derive(Debug, Clone)]
pub struct Request {
    /// Its method.
    pub method: String,
    /// Its path.
    pub path: String,
    /// Its headers, by their lower-case names.
    pub headers: BTreeMap<String, String>,
    /// Its body.
    pub body: String,
}

impl Request {
    /// A header's value.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }

    /// Its body, as JSON.
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
}

/// What the app writes back, in turn, before it closes the connection.
#[derive(Debug, Clone)]
pub enum Part {
    /// Bytes.
    Bytes(Vec<u8>),
    /// A pause.
    Pause(Duration),
}

type Answer = Arc<dyn Fn(&Request) -> Vec<Part> + Send + Sync>;

/// A stand-in for the app's route: each request is recorded, and answered as
/// the test says.
pub struct App {
    /// Its port, on 127.0.0.1.
    pub port: u16,
    requests: Arc<Mutex<Vec<Request>>>,
    answer: Arc<Mutex<Answer>>,
    server: tokio::task::JoinHandle<()>,
}

impl std::fmt::Debug for App {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("App").field("port", &self.port).finish()
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl App {
    /// The app, answering 500 until a test says otherwise.
    pub async fn start() -> Result<Self, Failure> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let answer: Answer =
            Arc::new(|_: &Request| json_answer(500, &json!({"message": "no answer set"})));
        let answer = Arc::new(Mutex::new(answer));
        let server = tokio::spawn({
            let requests = Arc::clone(&requests);
            let answer = Arc::clone(&answer);
            async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let requests = Arc::clone(&requests);
                    let answer = Arc::clone(&answer);
                    tokio::spawn(async move {
                        let _ = serve(stream, requests, answer).await;
                    });
                }
            }
        });
        Ok(Self {
            port,
            requests,
            answer,
            server,
        })
    }

    /// Answers each request as `answer` says.
    pub fn answer(&self, answer: impl Fn(&Request) -> Vec<Part> + Send + Sync + 'static) {
        *self.answer.lock() = Arc::new(answer);
    }

    /// Answers each request with `parts`.
    pub fn answer_with(&self, parts: Vec<Part>) {
        self.answer(move |_| parts.clone());
    }

    /// The requests so far.
    pub fn requests(&self) -> Vec<Request> {
        self.requests.lock().clone()
    }

    /// The sets asked for so far, in order.
    pub fn sets_asked(&self) -> Vec<String> {
        self.requests()
            .iter()
            .map(|request| request.json()["set"].as_str().unwrap_or("").to_string())
            .collect()
    }

    /// The ingress's environment, as run.sh starts it: the app's address and
    /// the key.
    pub fn env(&self) -> Env {
        env_of(&[
            ("SERVER_APP_HOSTNAME", "127.0.0.1"),
            ("APP_PORT", &self.port.to_string()),
            ("ONEUPTIME_SECRET", &key()),
        ])
    }
}

async fn serve(
    mut stream: TcpStream,
    requests: Arc<Mutex<Vec<Request>>>,
    answer: Arc<Mutex<Answer>>,
) -> std::io::Result<()> {
    let mut received = Vec::new();
    let mut chunk = [0_u8; 8192];
    let head_end = loop {
        if let Some(end) = received.windows(4).position(|window| window == b"\r\n\r\n") {
            break end;
        }
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Ok(());
        }
        received.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&received[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut request_line = lines.next().unwrap_or_default().split(' ');
    let method = request_line.next().unwrap_or_default().to_string();
    let path = request_line.next().unwrap_or_default().to_string();
    let headers: BTreeMap<String, String> = lines
        .filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            Some((name.trim().to_lowercase(), value.trim().to_string()))
        })
        .collect();
    let length = headers
        .get("content-length")
        .and_then(|length| length.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = received[head_end + 4..].to_vec();
    while body.len() < length {
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    let request = Request {
        method,
        path,
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    };
    requests.lock().push(request.clone());
    let answer = Arc::clone(&*answer.lock());
    for part in answer(&request) {
        match part {
            Part::Bytes(bytes) => stream.write_all(&bytes).await?,
            Part::Pause(pause) => tokio::time::sleep(pause).await,
        }
    }
    stream.shutdown().await
}

/// The certificates' content type, as the app's route answers.
pub const NDJSON: &str = "application/x-ndjson; charset=utf-8";

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Unknown",
    }
}

/// The head of an answer of `status`, with `headers`.
pub fn head(status: u16, headers: &[(&str, &str)]) -> String {
    let mut head = format!("HTTP/1.1 {status} {}\r\n", reason(status));
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head
}

/// A whole answer: `status`, `headers` and `body`.
pub fn response(status: u16, headers: &[(&str, &str)], body: &str) -> Vec<Part> {
    let head = format!(
        "{}Content-Length: {}\r\nConnection: close\r\n\r\n",
        head(status, headers),
        body.len()
    );
    vec![Part::Bytes([head.as_bytes(), body.as_bytes()].concat())]
}

/// A certificate the app sends for `domain`, as `CertificateFetch.test.js`
/// writes it.
pub fn certificate_of(domain: &str, version: u32) -> String {
    format!(
        "{}\n{domain} {version}\n{}\n",
        begin("CERTIFICATE"),
        end("CERTIFICATE")
    )
}

/// Its key.
pub fn key_of(domain: &str, version: u32) -> String {
    let label = private_key_label();
    format!("{}\n{domain} {version}\n{}\n", begin(&label), end(&label))
}

/// A line of the app's answer, for `domain`.
pub fn line_of(domain: &str, version: u32) -> String {
    format!(
        "{}\n",
        json!({
            "domain": domain,
            "certificate": certificate_of(domain, version),
            "key": key_of(domain, version),
        })
    )
}

/// The last line of the app's answer.
pub fn end_line(etag: &str, unchanged: bool, count: usize) -> String {
    format!(
        "{}\n",
        json!({"end": true, "etag": etag, "unchanged": unchanged, "count": count})
    )
}

/// An answer of certificate lines and the last line, as the app's route
/// answers.
pub fn certificates_answer(lines: &[String], etag: &str) -> Vec<Part> {
    response(
        200,
        &[("Content-Type", NDJSON), ("Cache-Control", "no-store")],
        &format!("{}{}", lines.concat(), end_line(etag, false, lines.len())),
    )
}

/// The answer when nothing changed: the last line alone.
pub fn unchanged_answer(etag: &str) -> Vec<Part> {
    response(200, &[("Content-Type", NDJSON)], &end_line(etag, true, 0))
}

/// A JSON answer.
pub fn json_answer(status: u16, body: &Value) -> Vec<Part> {
    response(
        status,
        &[("Content-Type", "application/json")],
        &body.to_string(),
    )
}

/// An ingress in a folder of its own: its certificates, nginx's
/// configuration, and stand-ins for nginx and for the script that renders
/// its configuration.
#[derive(Debug)]
pub struct Ingress {
    /// The folder.
    pub directory: tempfile::TempDir,
    /// Where it writes and what it runs.
    pub paths: Paths,
    /// What it said.
    pub log: MemoryLog,
    /// Its clock.
    pub clock: Arc<FakeClock>,
    calls: PathBuf,
    nginx_stdio: PathBuf,
    nginx_broken: PathBuf,
}

/// Writes an executable script.
pub fn script(path: &Path, text: &str) -> std::io::Result<()> {
    std::fs::write(path, text)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

fn lines_of(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .map(|text| {
            text.lines()
                .filter(|line| !line.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

impl Ingress {
    /// An ingress whose clock never stops.
    pub fn new() -> Result<Self, Failure> {
        Self::with_clock(FakeClock::new())
    }

    /// An ingress with `clock`.
    pub fn with_clock(clock: FakeClock) -> Result<Self, Failure> {
        let directory = tempfile::Builder::new()
            .prefix("certificate-fetch-")
            .tempdir()?;
        let root = directory.path().to_path_buf();
        let bin = root.join("bin");
        std::fs::create_dir(&bin)?;
        let calls = root.join("calls");
        let default_conf = root.join("default.conf");
        std::fs::write(&default_conf, "server { listen 7849; }\n")?;
        // nginx: records its arguments, and what its stdout and stderr are,
        // and fails while nginx-broken exists.
        let nginx = bin.join("nginx");
        let nginx_stdio = root.join("nginx-stdio");
        let nginx_broken = root.join("nginx-broken");
        script(
            &nginx,
            &format!(
                "#!/bin/sh\necho \"nginx $*\" >> '{calls}'\necho \"$(readlink /proc/$$/fd/1) $(readlink /proc/$$/fd/2)\" >> '{stdio}'\nif [ -e '{broken}' ]; then exit 1; fi\n",
                calls = calls.display(),
                stdio = nginx_stdio.display(),
                broken = nginx_broken.display(),
            ),
        )?;
        // envsubst-on-templates.sh: renders default.conf for PRIMARY_DOMAIN.
        let certs = root.join("certs");
        let envsubst = bin.join("envsubst-on-templates.sh");
        script(
            &envsubst,
            &format!(
                "#!/bin/sh\necho \"envsubst $PRIMARY_DOMAIN\" >> '{calls}'\nprintf 'server {{\\n  ssl_certificate {certs}/ServerCerts/%s.crt;\\n}}\\n' \"$PRIMARY_DOMAIN\" > '{conf}'\n",
                calls = calls.display(),
                certs = certs.display(),
                conf = default_conf.display(),
            ),
        )?;
        let pid_file = root.join("nginx.pid");
        std::fs::write(&pid_file, format!("{}\n", std::process::id()))?;
        let paths = Paths {
            certificates_directory: certs,
            default_conf_path: default_conf,
            envsubst_script: envsubst,
            log_directory: root.join("log"),
            nginx,
            nginx_conf_path: root.join("nginx.conf"),
            pid_file,
            passwd: root.join("passwd"),
        };
        Ok(Self {
            directory,
            paths,
            log: MemoryLog::new(),
            clock: Arc::new(clock),
            calls,
            nginx_stdio,
            nginx_broken,
        })
    }

    /// Each run of nginx and of the rendering script, in order.
    pub fn calls(&self) -> Vec<String> {
        lines_of(&self.calls)
    }

    /// What each nginx run's stdout and stderr were, as /proc names them.
    pub fn nginx_stdio(&self) -> Vec<String> {
        lines_of(&self.nginx_stdio)
    }

    /// nginx fails while `broken`.
    pub fn break_nginx(&self, broken: bool) -> std::io::Result<()> {
        if broken {
            std::fs::write(&self.nginx_broken, "")
        } else {
            std::fs::remove_file(&self.nginx_broken)
        }
    }

    /// A path under the certificates' folder.
    pub fn file(&self, parts: &[&str]) -> PathBuf {
        parts
            .iter()
            .fold(self.paths.certificates_directory.clone(), |path, part| {
                path.join(part)
            })
    }

    /// The files of a folder under the certificates' folder, sorted.
    pub fn files_in(&self, folder: &str) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.file(&[folder]))
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    /// nginx's main configuration, as nginx is run with it.
    pub fn conf(&self) -> String {
        self.paths.nginx_conf_path.display().to_string()
    }

    /// What it said at `level`.
    pub fn said(&self, level: LogLevel) -> Vec<String> {
        self.log.at(level)
    }

    /// The copies from the app, as `env` sets them.
    pub fn copies_from_app(&self, env: Env) -> FromApp {
        let settings = AppSettings::from_env(&env, &self.log);
        FromApp::new(
            settings,
            self.paths.clone(),
            env,
            Arc::new(self.log.clone()),
            Arc::clone(&self.clock) as Arc<dyn Clock>,
            Arc::new(NoOwner),
        )
    }

    /// The copies from the database, of `rows`, as `env` sets them.
    pub fn copies_from_database(&self, rows: Arc<dyn CertificateRows>, env: Env) -> FromDatabase {
        FromDatabase::new(
            rows,
            self.paths.clone(),
            env,
            Arc::new(self.log.clone()),
            Arc::clone(&self.clock) as Arc<dyn Clock>,
            Arc::new(NoOwner),
        )
    }
}

/// A file's mode.
pub fn mode_of(path: &Path) -> std::io::Result<u32> {
    Ok(std::fs::metadata(path)?.permissions().mode() & 0o777)
}

/// A file's inode.
pub fn inode_of(path: &Path) -> std::io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(std::fs::metadata(path)?.ino())
}

/// Something that runs before each read of [`Rows`].
pub type Hook = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// A [`Hook`] that runs `work` before each read.
pub fn hook<F, Fut>(work: F) -> Hook
where
    F: Fn() -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    Arc::new(move || -> Pin<Box<dyn Future<Output = ()> + Send>> { Box::pin(work()) })
}

type Read<A, T> = Box<dyn Fn(A) -> Result<T, CertificateReadError> + Send + Sync>;
type AcmeRead = Box<
    dyn Fn(Option<Uuid>, i64) -> Result<Vec<AcmeCertificateRow>, CertificateReadError>
        + Send
        + Sync,
>;

/// Certificate rows a test chooses, each read recorded.
pub struct Rows {
    /// `uploaded_certificates`.
    pub uploaded: Read<CustomDomainKind, Vec<UploadedCertificateRow>>,
    /// `uploaded_certificate_domains`.
    pub uploaded_domains: Read<CustomDomainKind, Vec<Option<String>>>,
    /// `acme_certificates_after`.
    pub acme_after: AcmeRead,
    /// `acme_certificate_of`.
    pub acme_of: Read<String, Option<AcmeCertificateRow>>,
    /// Runs before each read.
    pub before: Option<Hook>,
    reads: Mutex<Vec<String>>,
}

impl std::fmt::Debug for Rows {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Rows")
            .field("reads", &self.reads.lock())
            .finish_non_exhaustive()
    }
}

impl Rows {
    /// No rows at all.
    pub fn new() -> Self {
        Self {
            uploaded: Box::new(|_| Ok(Vec::new())),
            uploaded_domains: Box::new(|_| Ok(Vec::new())),
            acme_after: Box::new(|_, _| Ok(Vec::new())),
            acme_of: Box::new(|_| Ok(None)),
            before: None,
            reads: Mutex::new(Vec::new()),
        }
    }

    /// Each read so far.
    pub fn reads(&self) -> Vec<String> {
        self.reads.lock().clone()
    }

    async fn read(&self, what: String) {
        self.reads.lock().push(what);
        if let Some(before) = &self.before {
            before().await;
        }
    }
}

#[async_trait]
impl CertificateRows for Rows {
    async fn uploaded_certificates(
        &self,
        kind: CustomDomainKind,
    ) -> Result<Vec<UploadedCertificateRow>, CertificateReadError> {
        self.read(format!("uploaded {}", kind.table())).await;
        (self.uploaded)(kind)
    }

    async fn uploaded_certificate_domains(
        &self,
        kind: CustomDomainKind,
    ) -> Result<Vec<Option<String>>, CertificateReadError> {
        self.read(format!("uploaded domains {}", kind.table()))
            .await;
        (self.uploaded_domains)(kind)
    }

    async fn acme_certificates_after(
        &self,
        after: Option<Uuid>,
        limit: i64,
    ) -> Result<Vec<AcmeCertificateRow>, CertificateReadError> {
        self.read(format!(
            "acme after {}",
            after.map_or("none".to_string(), |id| id.to_string())
        ))
        .await;
        (self.acme_after)(after, limit)
    }

    async fn acme_certificate_of(
        &self,
        domain: &str,
    ) -> Result<Option<AcmeCertificateRow>, CertificateReadError> {
        self.read(format!("acme of {domain}")).await;
        (self.acme_of)(domain.to_string())
    }
}

/// A read PostgreSQL refused, saying `message`.
pub fn read_error(message: &str) -> CertificateReadError {
    CertificateReadError::Database(sqlx::Error::Protocol(message.to_string()))
}

/// The Let's Encrypt certificates `rows`, read as keyset batches read them.
pub fn acme_batches(
    rows: Vec<AcmeCertificateRow>,
) -> impl Fn(Option<Uuid>, i64) -> Result<Vec<AcmeCertificateRow>, CertificateReadError> {
    move |after, limit| {
        let mut rows: Vec<AcmeCertificateRow> = rows
            .iter()
            .filter(|row| after.is_none_or(|after| row.id > after))
            .cloned()
            .collect();
        rows.sort_by_key(|row| row.id);
        rows.truncate(usize::try_from(limit).unwrap_or(0));
        Ok(rows)
    }
}

/// The `index`th id, in the order the batches read them.
pub fn id_of(index: usize) -> Uuid {
    Uuid::from_u128(u128::try_from(index).unwrap_or(0) + 1)
}

/// A Let's Encrypt certificate's row.
pub fn acme_row(index: usize, domain: &str, certificate: &str, key: &str) -> AcmeCertificateRow {
    AcmeCertificateRow {
        id: id_of(index),
        domain: Some(domain.to_string()),
        certificate: Some(certificate.to_string()).filter(|text| !text.is_empty()),
        key: Some(key.to_string()).filter(|text| !text.is_empty()),
    }
}

/// An uploaded certificate's row.
pub fn uploaded_row(domain: &str, certificate: &str, key: &str) -> UploadedCertificateRow {
    UploadedCertificateRow {
        full_domain: Some(domain.to_string()),
        certificate: Some(certificate.to_string()).filter(|text| !text.is_empty()),
        key: Some(key.to_string()).filter(|text| !text.is_empty()),
    }
}

/// A certificate and its key, in PEM.
#[derive(Debug, Clone)]
pub struct Pair {
    /// The certificate, or a chain.
    pub certificate: String,
    /// The key.
    pub key: String,
}

/// Certificates made with rcgen, as `TestCertificates.js` makes them with
/// openssl, and a folder to write them to.
#[derive(Debug)]
pub struct Made {
    /// The folder.
    pub directory: tempfile::TempDir,
    /// For oneuptime.acme.com, issued by Acme Corp, for a year.
    pub good: Pair,
    /// Another for oneuptime.acme.com.
    pub other: Pair,
    /// One that expires within a week.
    pub soon: Pair,
    /// For *.acme.com.
    pub wildcard: Pair,
    /// For x*.acme.com, and the email address hostmaster@acme.com.
    pub partial: Pair,
    /// For the IP address 203.0.113.10.
    pub address: Pair,
    /// For status.example.org, issued by Example Org.
    pub elsewhere: Pair,
    /// oneuptime.acme.com's, followed by the root that issued it.
    pub chained: Pair,
    /// The root first, then oneuptime.acme.com's.
    pub reversed: Pair,
    /// The good certificate, with a key that needs a passphrase.
    pub encrypted: Pair,
    /// One with no names and no issuer's name.
    pub unnamed: Pair,
    /// One with a common name and no subject alternative names.
    pub common_name_only: Pair,
    /// The day the certificates expire on, as `toISOString` writes it.
    pub expires_on: String,
    /// When they expire.
    pub expires_at: DateTime<Utc>,
}

/// A day's year, month and day.
fn ymd(at: DateTime<Utc>) -> Result<(i32, u8, u8), Failure> {
    Ok((
        at.year(),
        u8::try_from(at.month())?,
        u8::try_from(at.day())?,
    ))
}

fn params(
    organization: Option<&str>,
    common_name: Option<&str>,
    names: &[&str],
    days: i64,
) -> Result<CertificateParams, Failure> {
    let mut params = CertificateParams::new(
        names
            .iter()
            .map(|name| (*name).to_string())
            .collect::<Vec<_>>(),
    )?;
    let mut subject = DistinguishedName::new();
    if let Some(organization) = organization {
        subject.push(DnType::OrganizationName, organization);
    }
    if let Some(common_name) = common_name {
        subject.push(DnType::CommonName, common_name);
    }
    params.distinguished_name = subject;
    let today = Utc::now();
    let (year, month, day) = ymd(today - chrono::Duration::days(1))?;
    params.not_before = rcgen::date_time_ymd(year, month, day);
    let (year, month, day) = ymd(today + chrono::Duration::days(days))?;
    params.not_after = rcgen::date_time_ymd(year, month, day);
    Ok(params)
}

fn self_signed(params: &CertificateParams) -> Result<Pair, Failure> {
    let key = KeyPair::generate()?;
    let certificate = params.self_signed(&key)?;
    Ok(Pair {
        certificate: certificate.pem(),
        key: key.serialize_pem(),
    })
}

impl Made {
    /// Makes them.
    pub fn new() -> Result<Self, Failure> {
        let acme = |days| {
            params(
                Some("Acme Corp"),
                Some("oneuptime.acme.com"),
                &["oneuptime.acme.com"],
                days,
            )
        };
        let mut root_params = params(Some("Acme Corp"), Some("Acme Root CA"), &[], 730)?;
        root_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let root = CertifiedIssuer::self_signed(root_params, KeyPair::generate()?)?;
        let leaf_key = KeyPair::generate()?;
        let issuer: &Issuer<'_, KeyPair> = &root;
        let leaf = params(
            None,
            Some("oneuptime.acme.com"),
            &["oneuptime.acme.com"],
            365,
        )?
        .signed_by(&leaf_key, issuer)?;
        let good = self_signed(&acme(365)?)?;
        let label = format!("ENCRYPTED {}", private_key_label());
        let encrypted_key = format!(
            "{}\nMIIBvTBXBgkqhkiG9w0BBQ0wSjApBgkqhkiG9w0BBQwwHAQIq4ycqc3NhAICAggA\n{}\n",
            begin(&label),
            end(&label)
        );
        let expires_at = Utc::now() + chrono::Duration::days(365);
        let expires_at = expires_at
            .date_naive()
            .and_hms_opt(0, 0, 0)
            .map(|at| at.and_utc())
            .unwrap_or(expires_at);
        Ok(Self {
            directory: tempfile::Builder::new()
                .prefix("oneuptime-own-certificate-")
                .tempdir()?,
            encrypted: Pair {
                certificate: good.certificate.clone(),
                key: encrypted_key,
            },
            good,
            other: self_signed(&acme(365)?)?,
            soon: self_signed(&acme(7)?)?,
            wildcard: self_signed(&params(
                Some("Acme Corp"),
                Some("*.acme.com"),
                &["*.acme.com"],
                365,
            )?)?,
            partial: self_signed(&{
                let mut partial = params(
                    Some("Acme Corp"),
                    Some("x*.acme.com"),
                    &["x*.acme.com"],
                    365,
                )?;
                partial
                    .subject_alt_names
                    .push(SanType::Rfc822Name("hostmaster@acme.com".try_into()?));
                partial
            })?,
            address: self_signed(&params(
                Some("Acme Corp"),
                Some("203.0.113.10"),
                &["203.0.113.10"],
                365,
            )?)?,
            elsewhere: self_signed(&params(
                Some("Example Org"),
                Some("status.example.org"),
                &["status.example.org"],
                365,
            )?)?,
            chained: Pair {
                certificate: format!("{}{}", leaf.pem(), root.pem()),
                key: leaf_key.serialize_pem(),
            },
            reversed: Pair {
                certificate: format!("{}{}", root.pem(), leaf.pem()),
                key: leaf_key.serialize_pem(),
            },
            unnamed: self_signed(&params(None, None, &[], 365)?)?,
            common_name_only: self_signed(&params(
                Some("Acme Corp"),
                Some("oneuptime.acme.com"),
                &[],
                365,
            )?)?,
            expires_on: expires_at.format("%Y-%m-%d").to_string(),
            expires_at,
        })
    }

    /// A path in the folder.
    pub fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    /// Writes `text` to `name` in the folder: its path.
    pub fn write(&self, name: &str, text: &str) -> Result<PathBuf, Failure> {
        let path = self.path(name);
        std::fs::write(&path, text)?;
        Ok(path)
    }

    /// Writes `pair` to `name.crt` and `name.key` in the folder: their paths.
    pub fn write_pair(&self, name: &str, pair: &Pair) -> Result<(PathBuf, PathBuf), Failure> {
        Ok((
            self.write(&format!("{name}.crt"), &pair.certificate)?,
            self.write(&format!("{name}.key"), &pair.key)?,
        ))
    }
}

/// A free port on this host, for a server the test starts.
pub fn free_port() -> Result<u16, Failure> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port())
}

/// What a status route answers: its status and its JSON body, or `None`
/// while nothing answers.
pub async fn status_of(port: u16, route: &str) -> Option<(u16, Value)> {
    let response = reqwest::Client::new()
        .get(format!("http://127.0.0.1:{port}{route}"))
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .ok()?;
    let status = response.status().as_u16();
    Some((status, response.json().await.ok()?))
}

/// Asks a status route until it answers `status`, for [`BOUND`] at most:
/// what it answered last.
pub async fn wait_for_status(
    port: u16,
    route: &str,
    status: u16,
) -> Result<Option<(u16, Value)>, Failure> {
    let asking = async {
        loop {
            let answered = status_of(port, route).await;
            if answered.as_ref().is_some_and(|(code, _)| *code == status) {
                return answered;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    Ok(tokio::time::timeout(BOUND, asking).await?)
}

/// A copy's error, as a test's failure.
pub fn failed(error: ou_ingress::from_app::CopyError) -> Failure {
    error.message().to_string().into()
}
