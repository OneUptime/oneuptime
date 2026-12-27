//! The port of a server that starts or stops beside one that serves, as during an update with
//! Docker Compose (`Scripts/Install/StartBeside.sh`).
//!
//! The ingress finds both by one name, and Docker's name server gives it both addresses as soon as
//! the new container runs. A server that took requests at once would answer half of them with a
//! 503 until its migrations are done. So this one is open to its own container alone, where the
//! health check asks, until its routes are there: whoever else asks is refused, and nginx goes to
//! the server that serves.
//!
//! One that stops refuses everybody, and nginx leaves it alone for ten seconds. Its address is
//! gone as soon as it has ended, while nginx asks who there is every five seconds: a request it
//! sent there would wait for an answer that never comes. So the server stays for a moment.
//!
//! In Kubernetes the Service sends a pod no request before it is ready, and the kubelet asks from
//! outside the pod how it is, so there the port is open from the start.

use axum::Router;
use ou_config::setup::InstallKind;
use ou_config::{AppConfig, EnvSource};
use ou_runtime::listen::{address, listen};
use ou_runtime::{ShutdownController, ShutdownSignal, StartupGate};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

/// The address that only this container reaches, which `oneuptime-healthcheck` asks.
pub(crate) const THIS_CONTAINER: &str = "127.0.0.1";

/// How long the other server may take to let a connection in.
const LETS_IN_WITHIN: Duration = Duration::from_secs(2);

/// How long an answer to the health check may still take once the port opens to everybody.
const HEALTH_CHECK_ENDS_WITHIN: Duration = Duration::from_secs(1);

/// How long a server that stops goes on refusing requests. With the five seconds until nginx asks
/// who there is, it is less than the ten for which nginx leaves alone who refused it.
const REFUSES_FOR: Duration = Duration::from_secs(4);

/// Whether another server takes requests on `port` under the name the ingress finds this one by.
pub(crate) async fn another_serves(env: &EnvSource, port: u16) -> bool {
    if InstallKind::from_env(env) != InstallKind::DockerCompose {
        return false;
    }
    let name = env
        .get_non_empty("SERVER_APP_HOSTNAME")
        .unwrap_or_else(|| "app".to_string());
    let connecting = TcpStream::connect((name.trim(), port));
    matches!(
        tokio::time::timeout(LETS_IN_WITHIN, connecting).await,
        Ok(Ok(_))
    )
}

/// Keeps a server that has closed its `port` for good for a moment when another one serves.
pub(crate) async fn refuse_for_a_while(env: EnvSource, port: u16) {
    if another_serves(&env, port).await {
        tokio::time::sleep(REFUSES_FOR).await;
    }
}

/// Serves `router` on `this_container` until the server has its `routes`, or stops, and opens the
/// port of `config` to everybody then.
pub(crate) async fn open_once_ready(
    config: &AppConfig,
    this_container: TcpListener,
    router: Router,
    mut routes: watch::Receiver<Option<Router>>,
    stops: ShutdownSignal,
) -> Result<TcpListener, String> {
    let opens = ShutdownController::new();
    let serving = crate::serve_router_with_bounded_drain(
        this_container,
        router,
        opens.subscribe(),
        HEALTH_CHECK_ENDS_WITHIN,
    );
    let waiting = async {
        tokio::select! {
            _ = routes.wait_for(Option::is_some) => {}
            () = stops.wait() => {}
        }
        opens.trigger(&StartupGate::new(
            config.product_name.as_str(),
            "its routes",
        ));
    };
    tokio::join!(serving, waiting);
    let everybody = address(&config.bind_host, config.port);
    let listener = listen(&config.bind_host, config.port)
        .await
        .map_err(|error| format!("failed to bind {everybody}: {error}"))?;
    tracing::info!(local_addr = %everybody, "This server is ready and takes requests beside the one that served before it.");
    Ok(listener)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use ou_runtime::RuntimeState;
    use std::sync::Arc;
    use tokio::time::{timeout, Instant};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What the ingress reaches this container by, and the one that serves: this machine answers
    /// on both, each apart from [`THIS_CONTAINER`].
    const FROM_OUTSIDE: &str = "127.0.0.2";
    const THE_OTHER: &str = "127.0.0.3";

    const LONG_ENOUGH: Duration = Duration::from_secs(20);

    fn compose_env(name: &str) -> EnvSource {
        EnvSource::from_pairs([
            ("INSTALLED_WITH", "docker-compose"),
            ("SERVER_APP_HOSTNAME", name),
        ])
    }

    /// A port that nobody has on [`THIS_CONTAINER`], [`FROM_OUTSIDE`] or [`THE_OTHER`].
    async fn free_port() -> std::io::Result<u16> {
        loop {
            let port = TcpListener::bind((THIS_CONTAINER, 0))
                .await?
                .local_addr()?
                .port();
            let is_free = TcpListener::bind((FROM_OUTSIDE, port)).await.is_ok()
                && TcpListener::bind((THE_OTHER, port)).await.is_ok();
            if is_free {
                return Ok(port);
            }
        }
    }

    fn opened_from_outside(port: u16) -> Result<AppConfig, ou_config::ConfigError> {
        let env = EnvSource::from_pairs([("BIND_HOST", FROM_OUTSIDE)]);
        AppConfig::from_env(&env, None, Some(port))
    }

    /// Whether `host` answers a request for `path` with success.
    async fn answers(host: &str, port: u16, path: &str) -> bool {
        ou_app::healthcheck::check(&address(host, port), path, LONG_ENOUGH)
            .await
            .is_ok()
    }

    async fn refuses(host: &str, port: u16) -> bool {
        let refused = std::io::ErrorKind::ConnectionRefused;
        TcpStream::connect((host, port))
            .await
            .is_err_and(|error| error.kind() == refused)
    }

    #[tokio::test]
    async fn another_server_is_one_that_answers_under_the_name_the_ingress_asks() -> TestResult {
        let port = free_port().await?;
        assert!(!another_serves(&compose_env(THE_OTHER), port).await);
        let serving = TcpListener::bind((THE_OTHER, port)).await?;
        assert!(another_serves(&compose_env(THE_OTHER), port).await);
        assert!(!another_serves(&compose_env(FROM_OUTSIDE), port).await);

        // A pod's Service, and an installation of another kind, find a server in another way.
        let mut in_a_pod = compose_env(THE_OTHER);
        in_a_pod.set("KUBERNETES_SERVICE_HOST", "10.0.0.1");
        assert!(!another_serves(&in_a_pod, port).await);
        let elsewhere = EnvSource::from_pairs([("SERVER_APP_HOSTNAME", THE_OTHER)]);
        assert!(!another_serves(&elsewhere, port).await);

        drop(serving);
        assert!(!another_serves(&compose_env(THE_OTHER), port).await);
        Ok(())
    }

    #[tokio::test]
    async fn only_its_own_container_is_answered_until_it_is_ready() -> TestResult {
        let port = free_port().await?;
        let config = opened_from_outside(port)?;
        let this_container = TcpListener::bind((THIS_CONTAINER, port)).await?;
        let router = Router::new().route("/status/live", get(|| async { "ok" }));
        let (mounted, routes) = watch::channel::<Option<Router>>(None);
        let running = ShutdownController::new();
        let stops = running.subscribe();
        let opening = tokio::spawn(async move {
            open_once_ready(&config, this_container, router, routes, stops).await
        });

        assert!(answers(THIS_CONTAINER, port, "/status/live").await);
        assert!(refuses(FROM_OUTSIDE, port).await);
        assert!(!opening.is_finished());

        mounted.send_replace(Some(Router::new()));
        let opened = timeout(LONG_ENOUGH, opening).await???;
        assert_eq!(
            opened.local_addr()?.to_string(),
            address(FROM_OUTSIDE, port)
        );
        assert!(TcpStream::connect((FROM_OUTSIDE, port)).await.is_ok());
        Ok(())
    }

    #[tokio::test]
    async fn it_waits_no_longer_when_it_stops_or_cannot_start() -> TestResult {
        for stops_first in [true, false] {
            let port = free_port().await?;
            let config = opened_from_outside(port)?;
            let this_container = TcpListener::bind((THIS_CONTAINER, port)).await?;
            let (mounted, routes) = watch::channel::<Option<Router>>(None);
            let running = ShutdownController::new();
            let stops = running.subscribe();
            let opening = tokio::spawn(async move {
                open_once_ready(&config, this_container, Router::new(), routes, stops).await
            });
            if stops_first {
                running.trigger(&StartupGate::new("OneUptime", "test"));
            } else {
                drop(mounted);
            }
            timeout(LONG_ENOUGH, opening).await???;
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_port_it_cannot_open_is_named() -> TestResult {
        let port = free_port().await?;
        let config = opened_from_outside(port)?;
        let this_container = TcpListener::bind((THIS_CONTAINER, port)).await?;
        let _taken = TcpListener::bind((FROM_OUTSIDE, port)).await?;
        let (_mounted, routes) = watch::channel(Some(Router::new()));
        let running = ShutdownController::new();
        let refused = open_once_ready(
            &config,
            this_container,
            Router::new(),
            routes,
            running.subscribe(),
        )
        .await
        .err()
        .ok_or("the port was opened twice")?;
        assert!(
            refused.starts_with(&format!("failed to bind {FROM_OUTSIDE}:{port}: ")),
            "{refused}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn one_that_stops_alone_does_not_stay() -> TestResult {
        let port = free_port().await?;
        let stops = refuse_for_a_while(compose_env(THE_OTHER), port);
        assert!(timeout(REFUSES_FOR / 2, stops).await.is_ok());
        Ok(())
    }

    /// A server that serves the docs alone, and so needs no database.
    #[tokio::test]
    async fn a_server_beside_another_serves_once_it_is_ready_and_refuses_before_it_ends(
    ) -> TestResult {
        let root = tempfile::tempdir()?;
        let docs = root.path().join("app/FeatureSet/Docs");
        for folder in ["Content/en/introduction", "Locales", "Static"] {
            std::fs::create_dir_all(docs.join(folder))?;
        }
        let page = r#"{"title":"Getting Started","url":"/docs/introduction/getting-started"}"#;
        std::fs::write(
            docs.join("nav.json"),
            format!(r#"[{{"section":"Get Started","title":"Introduction","links":[{page}]}}]"#),
        )?;
        std::fs::write(
            docs.join("Content/en/introduction/getting-started.md"),
            "# Getting Started\n",
        )?;
        let port = free_port().await?;
        let _serving = TcpListener::bind((THE_OTHER, port)).await?;
        let mut env = compose_env(THE_OTHER);
        env.set("HOST", "oneuptime.example.com");
        env.set("ENABLED_FEATURES", "docs,api-reference,install");
        env.set("RUN_DATABASE_MIGRATIONS_ON_BOOT", "false");
        env.set("BIND_HOST", FROM_OUTSIDE);
        env.set("ONEUPTIME_FILES_ROOT", root.path().to_string_lossy());
        let config = AppConfig::from_env(&env, None, Some(port))?;
        let state = RuntimeState::new("api", "OneUptime", "18.8.0", "dev");
        let gate = state.gate().clone();
        let running = Arc::new(ShutdownController::new());
        let stops = running.subscribe();
        let server = tokio::spawn(async move {
            crate::serve_with_shutdown_inner(&config, &env, state, stops, None)
                .await
                .map_err(crate::ServeFailure::into_message)
        });

        let ready = async {
            while !answers(FROM_OUTSIDE, port, "/status/live").await {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        timeout(LONG_ENOUGH, ready).await?;
        assert!(refuses(THIS_CONTAINER, port).await);
        running.trigger(&gate);
        let closed = async {
            while !refuses(FROM_OUTSIDE, port).await {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        timeout(LONG_ENOUGH, closed).await?;
        let refusing_since = Instant::now();
        timeout(LONG_ENOUGH, server).await???;
        assert!(refusing_since.elapsed() > REFUSES_FOR / 2);
        Ok(())
    }
}
