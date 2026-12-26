//! The transport for a tool whose address the person gives
//! (`createToolImportAddressTransport`): Grafana OnCall, on Grafana Cloud or
//! the person's own install. The host is still only the one they gave, and
//! on top of the rules [`CatalogTransport`](super::http::CatalogTransport)
//! keeps, every request goes through OneUptime's egress guard, as every other
//! address a project member chooses does (`DataSourceEgressGuard`).
//!
//! Loopback, link-local (the 169.254.169.254 cloud metadata address),
//! reserved and multicast addresses are never called, on any install. A
//! private network address is not called on OneUptime Cloud; a self-hosted
//! OneUptime may read a tool on its own network, unless its operator set
//! `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`. The host is resolved and checked
//! before every request, every address it resolves to must pass, and the
//! socket dials exactly the addresses that were checked (no DNS rebinding).
//! Behind an outbound proxy (`HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY`) the
//! request goes through it, as every other request of the server does. There
//! are no redirects, so a checked host cannot send the request elsewhere.
//! Plain http goes out only where private addresses are allowed
//! (`allow_http`): OneUptime Cloud sends a key over https only.

use super::http::{
    HttpError, HttpErrorKind, HttpRequest, HttpResponse, ToolImportTransport, TransportError,
};
use async_trait::async_trait;
use http::Method;
use ou_http_kit::client::send_pinned_request;
use ou_http_kit::ssrf::SsrfPolicy;
use ou_notifications::smtp_egress::{
    allowed_addresses, EgressPolicy, HostResolver, SystemResolver,
};
use std::net::IpAddr;
use std::sync::Arc;
use url::Url;

/// The transport an import uses for an address the person gave
/// (`createToolImportAddressTransport`): a GET to that host only, checked by
/// the egress guard and pinned to the addresses it checked, through the
/// outbound proxy, no redirects, the answer's size capped, every status
/// handed back.
#[derive(Debug, Clone)]
pub struct AddressTransport {
    allowed_hosts: Vec<String>,
    tool_name: String,
    allow_http: bool,
    block_private: bool,
    resolver: Arc<dyn HostResolver>,
}

impl AddressTransport {
    /// A transport that calls only `allowed_hosts` (the host of the address
    /// the person gave), naming `tool_name` in its refusals: over https, or
    /// plain http too when `allow_http`; never a private network address when
    /// `block_private` (`shouldBlockPrivateAddresses`).
    pub fn new(
        allowed_hosts: Vec<String>,
        tool_name: &str,
        allow_http: bool,
        block_private: bool,
    ) -> Self {
        Self {
            allowed_hosts,
            tool_name: tool_name.to_string(),
            allow_http,
            block_private,
            resolver: Arc::new(SystemResolver),
        }
    }

    /// The transport, looking host names up with `resolver` rather than the
    /// system's resolver (Node's `egressOptions.resolveFunction`, the tests'
    /// seam).
    pub fn with_resolver(mut self, resolver: Arc<dyn HostResolver>) -> Self {
        self.resolver = resolver;
        self
    }

    /// What a refusal says when the request is not to the tool's own API.
    fn not_the_tools_api(&self) -> String {
        if self.allow_http {
            "An import only calls the tool's own API.".to_string()
        } else {
            format!("An import only calls {} over https.", self.tool_name)
        }
    }
}

/// A refusal, passed on to the person as it is and never tried again.
fn refused(message: String) -> TransportError {
    TransportError::Refused(HttpError {
        kind: HttpErrorKind::Rejected,
        message,
        status: None,
    })
}

#[async_trait]
impl ToolImportTransport for AddressTransport {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let Ok(url) = Url::parse(&request.url) else {
            return Err(refused("The request address is not valid.".to_string()));
        };
        let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
        let is_allowed_protocol =
            url.scheme() == "https" || (self.allow_http && url.scheme() == "http");
        if !is_allowed_protocol || !self.allowed_hosts.contains(&host) {
            return Err(refused(self.not_the_tools_api()));
        }
        // `assertUrlAllowedAndPin`, with the tool's name as the target's.
        let checked = allowed_addresses(
            &host,
            &self.tool_name,
            EgressPolicy::new(self.block_private),
            self.resolver.as_ref(),
        )
        .await
        .map_err(|refusal| {
            refused(if refusal.words.is_empty() {
                format!("{} could not be reached.", self.tool_name)
            } else {
                refusal.words
            })
        })?;
        let mut pinned: Vec<IpAddr> = Vec::new();
        for ip in checked {
            if !pinned.contains(&ip) {
                pinned.push(ip);
            }
        }
        // The egress guard has checked every address: the request's own check
        // holds it to the same policy, and says nothing of the network behind
        // it where private addresses are kept off.
        let policy = SsrfPolicy {
            allowed_protocols: if self.allow_http {
                vec!["https".to_string(), "http".to_string()]
            } else {
                vec!["https".to_string()]
            },
            allow_private_networks: !self.block_private,
            allowlist: Vec::new(),
            opaque_errors: self.block_private,
        };
        let response = send_pinned_request(
            &policy,
            &super::http::one_try(request.timeout_ms),
            Method::GET,
            url.as_str(),
            pinned,
            super::http::header_map(&request.headers),
            None,
        )
        .await
        .map_err(|error| TransportError::Failed(error.to_string()))?;
        Ok(super::http::response_of(response))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_import::adapters::fixture_api::RecordingPacer;
    use crate::tool_import::http::{ClientOptions, Pacer, ToolImportHttpClient};
    use axum::response::IntoResponse;
    use ou_http_kit::egress::check_address;
    use parking_lot::Mutex;
    use std::error::Error;

    type TestResult = Result<(), Box<dyn Error>>;

    const HOST: &str = "oncall.acme.example";
    const TOOL: &str = "Grafana OnCall";
    const USERS: &str = "https://oncall.acme.example/api/v1/users/";

    /// A resolver that answers every name the same way.
    #[derive(Debug)]
    struct Answers(Result<Vec<IpAddr>, String>);

    #[async_trait]
    impl HostResolver for Answers {
        async fn resolve(&self, _host: &str) -> Result<Vec<IpAddr>, String> {
            self.0.clone()
        }
    }

    /// OneUptime Cloud's transport for `host`: https only, no private network.
    fn cloud(host: &str) -> AddressTransport {
        AddressTransport::new(vec![host.to_string()], TOOL, false, true)
    }

    /// A self-hosted install's transport for `host`: http too, its own network too.
    fn self_hosted(host: &str) -> AddressTransport {
        AddressTransport::new(vec![host.to_string()], TOOL, true, false)
    }

    fn resolving(
        transport: AddressTransport,
        answer: Result<Vec<IpAddr>, String>,
    ) -> AddressTransport {
        transport.with_resolver(Arc::new(Answers(answer)))
    }

    fn ips(addresses: &[&str]) -> Result<Vec<IpAddr>, Box<dyn Error>> {
        let mut parsed = Vec::new();
        for address in addresses {
            parsed.push(address.parse::<IpAddr>()?);
        }
        Ok(parsed)
    }

    /// What `transport` answers a GET of `url` with: it must refuse it, before
    /// anything is sent.
    async fn refusal(transport: &AddressTransport, url: &str) -> Result<String, Box<dyn Error>> {
        let request = HttpRequest {
            url: url.to_string(),
            headers: vec![("Authorization".to_string(), "4f7c2a9e1b8d".to_string())],
            timeout_ms: 1000,
        };
        match transport.send(request).await {
            Err(TransportError::Refused(error)) => {
                assert_eq!(error.kind, HttpErrorKind::Rejected, "{url}");
                assert_eq!(error.status, None, "{url}");
                Ok(error.message)
            }
            Err(TransportError::Failed(message)) => {
                Err(format!("{url} was sent, and failed: {message}").into())
            }
            Ok(response) => Err(format!("{url} was sent, and answered {}", response.status).into()),
        }
    }

    #[tokio::test]
    async fn plain_http_is_refused_unless_the_install_may_reach_the_persons_own_network(
    ) -> TestResult {
        let over_https = "An import only calls Grafana OnCall over https.";
        assert_eq!(
            refusal(&cloud(HOST), "http://oncall.acme.example/api/v1/users/").await?,
            over_https
        );
        // On OneUptime Cloud a request elsewhere is refused in the same words.
        assert_eq!(
            refusal(&cloud(HOST), "https://elsewhere.example/api/v1/users/").await?,
            over_https
        );
        Ok(())
    }

    #[tokio::test]
    async fn only_the_host_given_is_called_and_only_over_http_or_https() -> TestResult {
        let own = self_hosted(HOST);
        for url in [
            "https://elsewhere.example/api/v1/users/",
            "https://oncall.acme.example.evil.example/api/v1/users/",
            "ftp://oncall.acme.example/api/v1/users/",
        ] {
            assert_eq!(
                refusal(&own, url).await?,
                "An import only calls the tool's own API.",
                "{url}"
            );
        }
        assert_eq!(
            refusal(&own, "not a url").await?,
            "The request address is not valid."
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_address_given_as_loopback_link_local_or_unspecified_is_refused_on_every_install(
    ) -> TestResult {
        for (host, url, refused_as) in [
            (
                "127.0.0.1",
                "https://127.0.0.1/api/v1/users/",
                "Grafana OnCall host 127.0.0.1 is not allowed: loopback address.",
            ),
            (
                "169.254.169.254",
                "https://169.254.169.254/latest/meta-data/",
                "Grafana OnCall host 169.254.169.254 is not allowed: link-local address (cloud metadata range).",
            ),
            (
                "169.254.10.20",
                "https://169.254.10.20/api/v1/users/",
                "Grafana OnCall host 169.254.10.20 is not allowed: link-local address (cloud metadata range).",
            ),
            (
                "0.0.0.0",
                "https://0.0.0.0/api/v1/users/",
                "Grafana OnCall host 0.0.0.0 is not allowed: unspecified address.",
            ),
            (
                "[::1]",
                "https://[::1]/api/v1/users/",
                "Grafana OnCall host ::1 is not allowed: loopback address.",
            ),
        ] {
            assert_eq!(refusal(&cloud(host), url).await?, refused_as, "{url}");
            assert_eq!(refusal(&self_hosted(host), url).await?, refused_as, "{url}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_private_network_address_given_is_refused_on_oneuptime_cloud() -> TestResult {
        assert_eq!(
            refusal(&cloud("10.0.3.7"), "https://10.0.3.7/api/v1/users/").await?,
            "Grafana OnCall host 10.0.3.7 is not allowed: private network address."
        );
        assert_eq!(
            refusal(&cloud("[fd12::7]"), "https://[fd12::7]/api/v1/users/").await?,
            "Grafana OnCall host fd12::7 is not allowed: private network address."
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_name_that_resolves_to_loopback_or_the_metadata_address_is_refused_on_every_install(
    ) -> TestResult {
        for (address, reason) in [
            ("127.0.0.1", "loopback address"),
            (
                "169.254.169.254",
                "link-local address (cloud metadata range)",
            ),
            ("169.254.10.20", "link-local address (cloud metadata range)"),
            ("0.0.0.0", "unspecified address"),
            ("::1", "loopback address"),
        ] {
            let on_cloud = resolving(cloud(HOST), Ok(ips(&[address])?));
            // On OneUptime Cloud the refusal says nothing about the network behind it.
            assert_eq!(
                refusal(&on_cloud, USERS).await?,
                "Grafana OnCall host oncall.acme.example could not be reached.",
                "{address}"
            );
            let own = resolving(self_hosted(HOST), Ok(ips(&[address])?));
            assert_eq!(
                refusal(&own, USERS).await?,
                format!("Grafana OnCall host oncall.acme.example resolves to {address}, which is not allowed: {reason}."),
                "{address}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_name_that_resolves_to_a_private_network_is_refused_on_oneuptime_cloud() -> TestResult
    {
        let on_cloud = resolving(cloud(HOST), Ok(ips(&["10.0.3.7"])?));
        assert_eq!(
            refusal(&on_cloud, USERS).await?,
            "Grafana OnCall host oncall.acme.example could not be reached."
        );
        Ok(())
    }

    #[tokio::test]
    async fn every_address_a_name_resolves_to_must_pass() -> TestResult {
        let on_cloud = resolving(cloud(HOST), Ok(ips(&["93.184.216.34", "192.168.1.10"])?));
        assert_eq!(
            refusal(&on_cloud, USERS).await?,
            "Grafana OnCall host oncall.acme.example could not be reached."
        );
        let own = resolving(self_hosted(HOST), Ok(ips(&["93.184.216.34", "127.0.0.1"])?));
        assert_eq!(
            refusal(&own, USERS).await?,
            "Grafana OnCall host oncall.acme.example resolves to 127.0.0.1, which is not allowed: loopback address."
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_name_that_does_not_resolve_is_refused_saying_why_only_on_a_self_hosted_install(
    ) -> TestResult {
        let unknown = || Err("failed to lookup address information".to_string());
        assert_eq!(
            refusal(&resolving(cloud(HOST), unknown()), USERS).await?,
            "Grafana OnCall host oncall.acme.example could not be reached."
        );
        assert_eq!(
            refusal(&resolving(self_hosted(HOST), unknown()), USERS).await?,
            "Could not resolve grafana oncall host oncall.acme.example: failed to lookup address information"
        );
        assert_eq!(
            refusal(&resolving(cloud(HOST), Ok(Vec::new())), USERS).await?,
            "Grafana OnCall host oncall.acme.example could not be reached."
        );
        assert_eq!(
            refusal(&resolving(self_hosted(HOST), Ok(Vec::new())), USERS).await?,
            "Could not resolve grafana oncall host oncall.acme.example."
        );
        Ok(())
    }

    /// An address of this machine that is not its loopback, or none where it
    /// has no other network. Nothing is sent to find it.
    fn own_network_address() -> Option<IpAddr> {
        let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
        socket.connect("192.0.2.1:9").ok()?;
        let ip = socket.local_addr().ok()?.ip();
        check_address(ip, false).is_none().then_some(ip)
    }

    #[tokio::test]
    async fn a_host_that_passes_is_called_at_the_address_checked_and_a_redirect_is_not_followed(
    ) -> TestResult {
        let Some(address) = own_network_address() else {
            return Ok(());
        };
        // Each request's path and query, and the key it carried.
        let seen: Arc<Mutex<Vec<[Option<String>; 2]>>> = Arc::default();
        let requests = Arc::clone(&seen);
        let answer = move |uri: axum::http::Uri, headers: axum::http::HeaderMap| {
            let token = headers
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                .map(ToString::to_string);
            requests.lock().push([Some(uri.to_string()), token]);
            let is_moved = uri.path() == "/moved/";
            async move {
                if is_moved {
                    return axum::response::Redirect::temporary("/api/v1/users/").into_response();
                }
                axum::Json(serde_json::json!({ "results": [] })).into_response()
            }
        };
        let listener = tokio::net::TcpListener::bind((address, 0)).await?;
        let port = listener.local_addr()?.port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, axum::Router::new().fallback(answer)).await;
        });
        // No DNS knows this name: only the address the guard checked answers for it.
        let own = resolving(self_hosted(HOST), Ok(vec![address, address]));
        let get = |path: &str| HttpRequest {
            url: format!("http://{HOST}:{port}{path}"),
            headers: vec![("Authorization".to_string(), "4f7c2a9e1b8d".to_string())],
            timeout_ms: 10_000,
        };
        let read = own
            .send(get("/api/v1/users/?page=1"))
            .await
            .map_err(|error| format!("{error:?}"))?;
        assert_eq!(read.status, 200);
        assert_eq!(read.body_json, Some(serde_json::json!({ "results": [] })));
        // A redirect is the answer, as it is: nothing follows it.
        let moved = own
            .send(get("/moved/"))
            .await
            .map_err(|error| format!("{error:?}"))?;
        assert_eq!(moved.status, 307);
        let token = Some("4f7c2a9e1b8d".to_string());
        assert_eq!(
            *seen.lock(),
            vec![
                [Some("/api/v1/users/?page=1".to_string()), token.clone()],
                [Some("/moved/".to_string()), token]
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_refused_address_stops_the_request_at_once_and_is_never_tried_again() -> TestResult {
        let pacer = RecordingPacer::at(0);
        let mut client = ToolImportHttpClient::new(
            ClientOptions {
                tool_name: TOOL.to_string(),
                base_url: "https://127.0.0.1".to_string(),
                base_path: String::new(),
                allow_http: false,
                allowed_hosts: vec!["127.0.0.1".to_string()],
                min_request_interval_ms: 1000,
                headers: vec![("Authorization".to_string(), "4f7c2a9e1b8d".to_string())],
                secrets: vec!["4f7c2a9e1b8d".to_string()],
                max_requests: 10,
                deadline_at_ms: 60_000,
                request_timeout_ms: 0,
            },
            Arc::new(cloud("127.0.0.1")),
            Arc::clone(&pacer) as Arc<dyn Pacer>,
        )
        .map_err(|error| error.message().to_string())?;
        let error = client
            .get_json("/api/v1/users/", &[])
            .await
            .err()
            .ok_or("expected a refusal")?;
        assert_eq!(error.kind, HttpErrorKind::Rejected);
        assert_eq!(
            error.message,
            "Grafana OnCall host 127.0.0.1 is not allowed: loopback address."
        );
        assert_eq!(client.request_count(), 1);
        assert!(pacer.waits().is_empty(), "{:?}", pacer.waits());
        Ok(())
    }
}
