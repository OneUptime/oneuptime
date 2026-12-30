//! Unified OneUptime native Rust agent library (`ou-agent`).
//!
//! Consolidates the Infrastructure, Kubernetes Log Tailer, Kubernetes Cost,
//! Kubernetes AI, Host AI, and Resource AI agents into a single zero-unsafe
//! modular crate.

pub(crate) mod ai_agent;
pub(crate) mod ceph_ai;
pub mod cloud_ai;
pub mod config;
pub mod data_observability;
pub mod database_ai;
pub mod database_identity;
pub(crate) mod direct_http;
pub mod docker_ai;
pub mod framework;
pub mod govc_ai;
pub mod health;
pub mod host;
pub mod host_ai;
pub mod k8s_ai;
pub mod k8s_cost;
pub mod k8s_logs;
pub mod kubectl_guard;
pub mod openstack_ai;
pub mod otlp;
pub mod posture;
pub(crate) mod proxmox;
pub(crate) mod proxmox_ai;
pub mod redact;
pub mod resource_ai;
pub mod severity;
pub mod spawn_sandbox;
pub(crate) mod trust;
pub mod xcp_ng_ai;

use crate::config::CollectorKind;
use crate::framework::CollectorRegistry;
use crate::host::HostCollector;
use crate::k8s_ai::K8sAiCollector;
use crate::k8s_cost::K8sCostCollector;
use crate::k8s_logs::K8sLogsCollector;
use crate::resource_ai::{HostAiCollector, ResourceAiCollector};
use std::sync::Arc;

/// Builds a [`CollectorRegistry`] populated with all 6 production collectors:
/// `host`, `host-ai`, `k8s-logs`, `k8s-cost`, `k8s-ai`, and `resource-ai`.
pub fn build_default_registry() -> CollectorRegistry {
    let mut registry = CollectorRegistry::new();
    registry.register(CollectorKind::Host, Arc::new(HostCollector::new()));
    registry.register(CollectorKind::HostAi, Arc::new(HostAiCollector::new()));
    registry.register(CollectorKind::K8sLogs, Arc::new(K8sLogsCollector::new()));
    registry.register(CollectorKind::K8sCost, Arc::new(K8sCostCollector::new()));
    registry.register(CollectorKind::K8sAi, Arc::new(K8sAiCollector::new()));
    registry.register(
        CollectorKind::ResourceAi,
        Arc::new(ResourceAiCollector::new()),
    );
    registry
}

/// Helpers shared by the collector test suites.
#[cfg(test)]
pub(crate) mod test_support {
    use axum::body::Bytes;
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::Router;
    use flate2::read::GzDecoder;
    use parking_lot::Mutex;
    use serde_json::Value;
    use std::collections::{BTreeMap, VecDeque};
    use std::fs::{self, File};
    use std::future::IntoFuture;
    use std::io::{self, Read};
    use std::net::SocketAddr;
    use std::path::Path;
    use std::sync::{Arc, Once};
    use std::thread::{self, ThreadId};
    use tempfile::NamedTempFile;
    use tokio::net::{TcpListener, TcpStream};
    use tokio_rustls::server::TlsStream;
    use tokio_rustls::TlsAcceptor;
    use tracing_subscriber::fmt::writer::OptionalWriter;

    /// The file each capturing test thread's events go to.
    static CAPTURES: Mutex<Vec<(ThreadId, File)>> = Mutex::new(Vec::new());
    static INSTALL: Once = Once::new();

    /// Captures this thread's `tracing` output (DEBUG and above) until dropped, so
    /// tests can assert on what a code path logged.
    ///
    /// One process-wide subscriber writes every event to the file of the thread that
    /// emitted it. A per-thread default subscriber lost events whenever tests ran in
    /// parallel: while a single dispatcher is registered, `tracing` decides whether a
    /// callsite is wanted from the registering thread's default alone, so a callsite
    /// first reached on a thread that captured nothing was cached as never wanted, and
    /// the capturing test's own event there was dropped.
    pub(crate) struct LogCapture {
        file: NamedTempFile,
    }

    impl LogCapture {
        pub(crate) fn start() -> io::Result<Self> {
            INSTALL.call_once(|| {
                let subscriber = tracing_subscriber::fmt()
                    .with_max_level(tracing::Level::DEBUG)
                    .with_ansi(false)
                    .with_writer(capture_writer)
                    .finish();
                // Fails only if a global subscriber is already set; none else is here.
                let _ = tracing::subscriber::set_global_default(subscriber);
            });
            // A callsite reached while the subscriber was being installed may have cached
            // "never wanted"; ask every callsite again.
            tracing::callsite::rebuild_interest_cache();
            let file = NamedTempFile::new()?;
            CAPTURES
                .lock()
                .push((thread::current().id(), file.reopen()?));
            Ok(Self { file })
        }

        /// Everything this thread logged since `start`.
        pub(crate) fn text(&self) -> io::Result<String> {
            fs::read_to_string(self.file.path())
        }
    }

    impl Drop for LogCapture {
        fn drop(&mut self) {
            let me = thread::current().id();
            CAPTURES.lock().retain(|(id, _)| *id != me);
        }
    }

    /// The emitting thread's capture file, or nowhere when that thread captures nothing.
    fn capture_writer() -> OptionalWriter<File> {
        let me = thread::current().id();
        CAPTURES
            .lock()
            .iter()
            .find(|(id, _)| *id == me)
            .and_then(|(_, file)| file.try_clone().ok())
            .map_or_else(OptionalWriter::none, OptionalWriter::some)
    }

    /// The code in one column of a table in `agents/{agent}/README.md`: what the README says that
    /// the agent says. The table's first line begins with `heads`; columns count from 1.
    pub(crate) fn code_in_readme(
        agent: &str,
        heads: &str,
        column: usize,
    ) -> io::Result<Vec<String>> {
        let agents = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../agents");
        let readme = fs::read_to_string(agents.join(agent).join("README.md"))?;
        let from_table = readme.lines().skip_while(|line| !line.starts_with(heads));
        let rows = from_table.skip(2).take_while(|line| line.starts_with('|'));
        let cells = rows.filter_map(|row| row.split('|').nth(column));
        // Every other piece between backticks is code.
        let code = cells.flat_map(|cell| cell.split('`').skip(1).step_by(2));
        Ok(code.map(str::to_string).collect())
    }

    /// Whether `said` has all of `quote`, in which "..." and "\u{2026}" stand for anything.
    pub(crate) fn is_quoted_from(quote: &str, said: &str) -> bool {
        let quote = quote.replace('\u{2026}', "...");
        let mut rest = said;
        quote
            .split("...")
            .map(str::trim)
            .all(|piece| match rest.split_once(piece) {
                Some((_, after)) => {
                    rest = after;
                    true
                }
                None => false,
            })
    }

    /// A fake OTLP logs endpoint answering each request with the next status of `answers`
    /// (200 once they run out), and keeping the JSON body of every request it accepted. It
    /// takes metrics the same way.
    pub(crate) async fn scripted_otlp(
        answers: &[u16],
    ) -> io::Result<(String, Arc<Mutex<Vec<Value>>>)> {
        let answers = Arc::new(Mutex::new(answers.iter().copied().collect::<VecDeque<_>>()));
        let accepted = Arc::new(Mutex::new(Vec::new()));
        let sink = accepted.clone();
        let take = post(move |body: Bytes| {
            let (answers, sink) = (answers.clone(), sink.clone());
            async move {
                let status = answers.lock().pop_front().unwrap_or(200);
                if status == 200 {
                    let mut text = String::new();
                    let _ = GzDecoder::new(&body[..]).read_to_string(&mut text);
                    sink.lock()
                        .push(serde_json::from_str(&text).unwrap_or_default());
                }
                StatusCode::from_u16(status).unwrap_or(StatusCode::OK)
            }
        });
        let app = Router::new()
            .route("/otlp/v1/logs", take.clone())
            .route("/otlp/v1/metrics", take);
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(axum::serve(listener, app).into_future());
        Ok((format!("http://{addr}"), accepted))
    }

    /// Connections on 127.0.0.1 that begin with a TLS handshake.
    struct TlsListener {
        tcp: TcpListener,
        acceptor: TlsAcceptor,
    }

    impl axum::serve::Listener for TlsListener {
        type Io = TlsStream<TcpStream>;
        type Addr = SocketAddr;

        async fn accept(&mut self) -> (Self::Io, Self::Addr) {
            loop {
                let Ok((tcp, client)) = self.tcp.accept().await else {
                    continue;
                };
                // A client that does not trust the certificate has ended its handshake.
                if let Ok(tls) = self.acceptor.accept(tcp).await {
                    return (tls, client);
                }
            }
        }

        fn local_addr(&self) -> io::Result<Self::Addr> {
            self.tcp.local_addr()
        }
    }

    /// Serves `app` over HTTPS on 127.0.0.1: its port, and the certificate of its own (PEM)
    /// that it presents for that address.
    pub(crate) async fn serve_https(
        app: Router,
    ) -> Result<(u16, String), Box<dyn std::error::Error>> {
        let made = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()])?;
        let key = rustls_pki_types::PrivatePkcs8KeyDer::from(made.signing_key.serialize_der());
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(vec![made.cert.der().clone()], key.into())?;
        let listener = TlsListener {
            tcp: TcpListener::bind("127.0.0.1:0").await?,
            acceptor: TlsAcceptor::from(Arc::new(config)),
        };
        let port = listener.tcp.local_addr()?.port();
        tokio::spawn(axum::serve(listener, app).into_future());
        Ok((port, made.cert.pem()))
    }

    /// How long a test waits for a task it spawned to end.
    const TASK_LIMIT: std::time::Duration = std::time::Duration::from_secs(10);

    /// Waits for `task` (a collector run, a fake server) to end, failing the test after
    /// [`TASK_LIMIT`] instead of hanging it when the task never does.
    pub(crate) async fn joined<T>(
        task: tokio::task::JoinHandle<T>,
    ) -> Result<T, Box<dyn std::error::Error>> {
        Ok(tokio::time::timeout(TASK_LIMIT, task).await??)
    }

    /// Writes an executable `/bin/sh` script at `path`.
    ///
    /// A child process writes it, so this process never holds it open for writing:
    /// exec'ing a file fails with ETXTBSY ("Text file busy") while any process has it
    /// open for writing, and a child another test thread is forking right then holds a
    /// copy of every descriptor open here until it execs.
    pub(crate) fn write_script(path: &Path, body: &str) -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let written = std::process::Command::new("/bin/sh")
            .args(["-c", r#"printf '%s' "$1" > "$0""#])
            .arg(path)
            .arg(body)
            .status()?;
        assert!(written.success(), "could not write {}", path.display());
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))
    }

    /// What a `/bin/sh` script was given as its environment, by name, from what `env` printed in
    /// it. Not what the shell adds itself: they all add PWD, bash and Alpine's BusyBox SHLVL too.
    pub(crate) fn environment_given(printed: &str) -> BTreeMap<String, String> {
        const THE_SHELLS_OWN: [&str; 4] = ["PWD", "OLDPWD", "SHLVL", "_"];
        printed
            .lines()
            .filter_map(|line| line.split_once('='))
            .filter(|(name, _)| !THE_SHELLS_OWN.contains(name))
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_registry_contains_all_six_collectors() -> Result<(), Box<dyn std::error::Error>> {
        let reg = build_default_registry();
        for name in [
            "host",
            "host-ai",
            "k8s-logs",
            "k8s-cost",
            "k8s-ai",
            "resource-ai",
        ] {
            let kind: CollectorKind = name.parse()?;
            assert_eq!(kind.as_str(), name);
            let collector = reg.get(kind).ok_or("missing collector")?;
            assert_eq!(collector.name(), name);
        }
        for retired in ["docker", "podman", "docker-swarm", "proxmox"] {
            assert!(
                retired.parse::<CollectorKind>().is_err(),
                "{retired} collector must not be accepted"
            );
        }
        Ok(())
    }
}
