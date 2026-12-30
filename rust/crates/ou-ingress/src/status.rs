//! `/status`, `/status/live` and `/status/ready` on `PORT`, as the Node
//! sidecar answers them: liveness asks nothing of the app or PostgreSQL;
//! readiness waits for nginx and the certificates' first copies
//! ([`crate::readiness`]).

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::response::Response;
use axum::Router;
use serde_json::json;
use tokio::net::TcpListener;

use crate::{Env, DEFAULT_STATUS_PORT};

/// Why the ingress is not ready yet.
#[async_trait]
pub trait Readiness: Send + Sync {
    /// Why not, or `None` when it is ready.
    async fn problem(&self) -> Option<String>;
}

/// The port `PORT` names, as `Number(process.env.PORT) || 7851` reads it.
pub fn port_of(env: &Env) -> u16 {
    env.get("PORT")
        .and_then(|port| ou_admin::text::js_trim(port).parse::<u16>().ok())
        .filter(|port| *port > 0)
        .unwrap_or(DEFAULT_STATUS_PORT)
}

fn answer(status: StatusCode, body: &serde_json::Value) -> Response {
    let mut response = Response::new(Body::from(body.to_string()));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json"),
    );
    response
}

/// The status routes, answered as `CertificateFetch.js`'s
/// `startStatusServer` answered them.
pub fn router(readiness: Arc<dyn Readiness>) -> Router {
    Router::new().fallback(move |request: Request<Body>| {
        let readiness = Arc::clone(&readiness);
        async move {
            if request.method() != Method::GET && request.method() != Method::HEAD {
                return answer(
                    StatusCode::METHOD_NOT_ALLOWED,
                    &json!({"message": "Method not allowed"}),
                );
            }
            match request.uri().path() {
                "/status" | "/status/live" => answer(StatusCode::OK, &json!({"status": "ok"})),
                "/status/ready" => match readiness.problem().await {
                    Some(problem) => answer(
                        StatusCode::SERVICE_UNAVAILABLE,
                        &json!({"message": problem}),
                    ),
                    None => answer(StatusCode::OK, &json!({"status": "ok"})),
                },
                _ => answer(StatusCode::NOT_FOUND, &json!({"message": "Not found"})),
            }
        }
    })
}

/// A listener on `port` on every address, as `server.listen(port)` listens:
/// IPv6 and IPv4 where the host has IPv6, IPv4 alone where it has not.
pub async fn listen(port: u16) -> std::io::Result<TcpListener> {
    match TcpListener::bind(SocketAddr::from((Ipv6Addr::UNSPECIFIED, port))).await {
        Ok(listener) => Ok(listener),
        Err(_) => TcpListener::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port))).await,
    }
}

/// Answers the status routes on `listener` until `stop` resolves.
pub async fn serve(
    listener: TcpListener,
    readiness: Arc<dyn Readiness>,
    stop: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    axum::serve(listener, router(readiness))
        .with_graceful_shutdown(stop)
        .await
}
