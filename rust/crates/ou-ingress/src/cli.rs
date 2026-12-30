//! `oneuptime-ingress`, as run.sh runs it:
//!   - `oneuptime-ingress`: the certificates copied from the app, and the
//!     status checks answered, until it cannot ask the app
//!     (as `node CertificateFetch.js` did); it exits with
//!     [`FALL_BACK_EXIT_STATUS`](crate::FALL_BACK_EXIT_STATUS) then;
//!   - `oneuptime-ingress --once`: each set copied from the app once
//!     (as `node CertificateFetch.js --once` did);
//!   - `oneuptime-ingress --from-database`: the certificates copied from
//!     PostgreSQL, and the status checks answered, for as long as the
//!     container runs (as the Node.js sidecar's `Index.ts` did);
//!   - `oneuptime-ingress host-certificate --check | --install [folder]`:
//!     your own certificate for HOST checked, or copied once before nginx
//!     starts (`node HostCertificate.js`).
//!
//! With `--help` or `--version` among its words it does none of that and
//! answers.
//!
//! SIGTERM and SIGINT stop it, with status 0.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use ou_admin::certificates::{EncryptionSecrets, PgCertificateRows};
use ou_config::datastores::{DatastoreConfig, PostgresSettings};
use ou_config::EnvSource;
use ou_db_pg::password_file::{follow_password_file, PasswordFileNews};
use ou_db_pg::tls::with_tls;
use ou_http_kit::{CertificateCheck, CHECKS_NOTHING};
use ou_runtime::printing::print_last;
use ou_runtime::LogStream;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{ConnectOptions, Connection};
#[cfg(unix)]
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::watch;

use crate::files::NginxOwner;
use crate::from_app::{AppSettings, FromApp};
use crate::from_database::FromDatabase;
use crate::own_telemetry::OwnTelemetry;
use crate::status::{self, Readiness};
use crate::{ConsoleLog, Env, Log, LogLevel, Paths, ServiceLog, SystemClock};

/// The connections the database sidecar's jobs share when
/// `DATABASE_MAX_OPEN_CONNECTIONS` does not say. Docker Compose and the Helm
/// chart give the ingress 5.
const POSTGRES_POOL_SIZE: u32 = 4;

/// Node's `EncryptionSecret` when `ENCRYPTION_SECRET` is unset.
const DEFAULT_ENCRYPTION_SECRET: &str = "secret";

/// What `oneuptime-ingress --help` says.
const HELP: &str = "\
The certificate sidecar of OneUptime's ingress, which the image starts beside nginx. Its settings
are environment variables.

Usage: oneuptime-ingress [--once | --from-database]
       oneuptime-ingress host-certificate --check | --install [certificates folder]

Commands:
  host-certificate  Check your own certificate for HOST, or copy it to the certificates folder

Options:
      --once           Copy the certificates from the app once, not for as long as this runs
      --from-database  Copy the certificates from PostgreSQL, not from the app
  -h, --help           Print help
  -V, --version        Print version
";

/// Runs `oneuptime-ingress` with `args`, as `env` sets it: its exit status.
pub async fn run(args: &[String], env: Env) -> i32 {
    run_until(args, env, stop_signal()).await
}

/// [`run`], stopped when `stop` resolves as SIGTERM would stop it.
pub async fn run_until(
    args: &[String],
    env: Env,
    stop: impl Future<Output = ()> + Send + 'static,
) -> i32 {
    run_stopped_by(args, env, Box::pin(stop)).await
}

/// A wait for something that stops the sidecar.
type Wait = Pin<Box<dyn Future<Output = ()> + Send>>;

/// [`run_until`], with its stop boxed, so the sidecar is compiled once
/// whatever stops it.
async fn run_stopped_by(args: &[String], env: Env, stop: Wait) -> i32 {
    if let Some(answer) = ou_runtime::help_or_version("oneuptime-ingress", HELP, args) {
        print_last(LogStream::Stdout, &answer);
        return 0;
    }
    match args.first().map(String::as_str) {
        Some("host-certificate") => {
            let mut out = std::io::stdout();
            let mut err = std::io::stderr();
            crate::host_certificate::run(&args[1..], &env, chrono::Utc::now(), &mut out, &mut err)
        }
        Some("--from-database") => {
            let log = Arc::new(ServiceLog::from_env(&env));
            let telemetry = OwnTelemetry::start(&env, log);
            let status = from_database(env, telemetry.log(), stop).await;
            telemetry.finish().await;
            status
        }
        _ if args.iter().any(|arg| arg == "--once") => {
            let from_app = from_app(env, Arc::new(ConsoleLog));
            from_app.run_once().await
        }
        _ => {
            let telemetry = OwnTelemetry::start(&env, Arc::new(ConsoleLog));
            let status = copy_from_the_app(env, telemetry.log(), stop).await;
            telemetry.finish().await;
            status
        }
    }
}

/// SIGTERM or SIGINT, whichever comes first of those that can be listened
/// for: with neither, nothing stops it but its end.
#[cfg(unix)]
async fn stop_signal() {
    let signals = [SignalKind::terminate(), SignalKind::interrupt()]
        .into_iter()
        .filter_map(|kind| signal(kind).ok())
        .map(|mut listening| -> Wait {
            Box::pin(async move {
                listening.recv().await;
            })
        });
    let never: Wait = Box::pin(std::future::pending());
    futures::future::select_all(signals.chain([never])).await;
}

#[cfg(not(unix))]
async fn stop_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

/// The copies from the app, as the container runs them.
fn from_app(env: Env, log: Arc<dyn Log>) -> FromApp {
    if CertificateCheck::of_process() == CertificateCheck::Skipped {
        log.say(LogLevel::Warn, CHECKS_NOTHING);
    }
    let settings = AppSettings::from_env(&env, log.as_ref());
    let paths = Paths::of_container(&env);
    let owner = Arc::new(NginxOwner::new(
        paths.passwd.clone(),
        rustix::process::getuid().is_root(),
    ));
    FromApp::new(settings, paths, env, log, Arc::new(SystemClock), owner)
}

/// A stop the status server and the copies both see.
fn stop_switch(stop: Wait) -> watch::Receiver<bool> {
    let (sender, receiver) = watch::channel(false);
    tokio::spawn(async move {
        stop.await;
        let _ = sender.send(true);
    });
    receiver
}

/// Resolves once `stopping` says so.
async fn stopped(mut stopping: watch::Receiver<bool>) {
    let _ = stopping.wait_for(|stop| *stop).await;
}

/// As `node CertificateFetch.js` did: the status checks answered on `PORT`,
/// and the certificates copied from the app until it cannot ask it.
async fn copy_from_the_app(env: Env, log: Arc<dyn Log>, stop: Wait) -> i32 {
    // The status checks do not wait for whoever reads the log.
    ou_runtime::printing::start_thread();
    let port = status::port_of(&env);
    let from_app = Arc::new(from_app(env, Arc::clone(&log)));
    let listener = match status::listen(port).await {
        Ok(listener) => listener,
        Err(error) => {
            log.say(
                LogLevel::Error,
                &format!("Stopped: listen on port {port}: {error}"),
            );
            return 1;
        }
    };
    let stopping = stop_switch(stop);
    let (close, closed) = watch::channel(false);
    let server = tokio::spawn(status::serve(
        listener,
        Arc::clone(&from_app) as Arc<dyn Readiness>,
        stopped(closed),
    ));
    let status = tokio::select! {
        status = from_app.run() => status,
        () = stopped(stopping) => 0,
    };
    let _ = close.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
    status
}

/// How the sidecar connects to the PostgreSQL in `settings`: its TLS as
/// Node's `DATABASE_SSL_*` asks for it.
pub fn postgres_options(settings: &PostgresSettings) -> PgConnectOptions {
    let options = PgConnectOptions::new()
        .host(&settings.host)
        .port(settings.port)
        .username(&settings.username)
        .password(&settings.password)
        .database(&settings.database)
        .application_name("oneuptime-ingress")
        .disable_statement_logging();
    with_tls(options, settings.tls.as_ref())
}

/// As the Node.js sidecar's `Index.ts` did: the status checks answered on
/// `PORT` at once, PostgreSQL connected to until it answers, then the three
/// jobs run for as long as this runs.
async fn from_database(env: Env, log: Arc<dyn Log>, stop: Wait) -> i32 {
    // The status checks do not wait for whoever reads the log.
    ou_runtime::printing::start_thread();
    // The settings read from files (SecretFiles.ts): one that cannot be
    // read stops the sidecar, saying why.
    let mut source =
        EnvSource::from_pairs(env.iter().map(|(key, value)| (key.clone(), value.clone())));
    if let Err(error) = source.expand_secret_files() {
        log.say(LogLevel::Error, &error.to_string());
        return 1;
    }
    for read in source.secret_files_read() {
        log.say(LogLevel::Info, &read.to_string());
    }
    let mut env = env;
    for setting in EnvSource::SECRETS_READ_FROM_FILES {
        if let Some(value) = source.get(setting) {
            env.insert((*setting).to_string(), value.to_string());
        }
    }
    let mut datastores = DatastoreConfig::from_env(&source);
    let pool_size =
        ou_config::postgres_pool_size(&source, POSTGRES_POOL_SIZE, &mut datastores.warnings);
    for warning in &datastores.warnings {
        log.say(LogLevel::Warn, &warning.message);
    }
    let connect_timeout = Duration::from_millis(datastores.postgres.connect_timeout_ms.max(1));
    let pool = PgPoolOptions::new()
        .max_connections(pool_size)
        .acquire_timeout(connect_timeout)
        .connect_lazy_with(postgres_options(&datastores.postgres));
    let say = Arc::clone(&log);
    follow_password_file(&source, vec![pool.clone()], move |news| {
        let level = match news {
            PasswordFileNews::Unreadable(_) => LogLevel::Error,
            PasswordFileNews::Changed(_) | PasswordFileNews::ReadAgain(_) => LogLevel::Info,
        };
        say.say(level, &news.to_string());
    });
    let current = source
        .encryption_secret()
        .unwrap_or_else(|| DEFAULT_ENCRYPTION_SECRET.to_string());
    let previous = source.previous_encryption_secret();
    let rows = Arc::new(PgCertificateRows::new(
        pool.clone(),
        EncryptionSecrets::new(current, previous),
    ));
    let paths = Paths::of_container(&env);
    let owner = Arc::new(NginxOwner::new(
        paths.passwd.clone(),
        rustix::process::getuid().is_root(),
    ));
    let port = status::port_of(&env);
    let from_database = Arc::new(FromDatabase::new(
        rows,
        paths,
        env,
        Arc::clone(&log),
        Arc::new(SystemClock),
        owner,
    ));
    from_database.say_refused_settings();
    let listener = match status::listen(port).await {
        Ok(listener) => listener,
        Err(error) => {
            log.say(
                LogLevel::Error,
                &format!("App Init Failed: listen on port {port}: {error}"),
            );
            return 1;
        }
    };
    log.say(
        LogLevel::Info,
        &format!("ingress server started on port: {port}"),
    );
    let mut stopping = stop_switch(stop);
    let (close, closed) = watch::channel(false);
    let server = tokio::spawn(status::serve(
        listener,
        Arc::clone(&from_database) as Arc<dyn Readiness>,
        stopped(closed),
    ));
    let connect = || {
        let options = pool.connect_options();
        async move {
            match tokio::time::timeout(connect_timeout, options.connect()).await {
                Ok(Ok(connection)) => {
                    let _ = connection.close().await;
                    Ok(())
                }
                Ok(Err(error)) => Err(error),
                Err(_) => Err(sqlx::Error::PoolTimedOut),
            }
        }
    };
    if from_database
        .connect_until_connected(connect, &mut stopping)
        .await
    {
        tokio::select! {
            _ = from_database.keep_copying_all() => {}
            () = stopped(stopping) => {}
        }
    }
    let _ = close.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
    pool.close().await;
    0
}
