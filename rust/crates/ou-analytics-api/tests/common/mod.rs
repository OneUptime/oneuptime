#![allow(dead_code)]

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use parking_lot::Mutex;
use serde_json::Value;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tower::ServiceExt;

pub type MockResponder = Arc<dyn Fn(&str) -> (u16, String) + Send + Sync>;

pub struct MockClickHouse {
    pub url: String,
    pub requests: Arc<Mutex<Vec<String>>>,
    responder: Arc<Mutex<MockResponder>>,
    handle: JoinHandle<()>,
}

impl MockClickHouse {
    pub async fn start(
        handler: impl Fn(&str) -> (u16, String) + Send + Sync + 'static,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let responder: Arc<Mutex<MockResponder>> = Arc::new(Mutex::new(Arc::new(handler)));

        let reqs_clone = Arc::clone(&requests);
        let resp_clone = Arc::clone(&responder);
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let reqs_c = Arc::clone(&reqs_clone);
                let resp_c = Arc::clone(&resp_clone);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 8192];
                    let mut content_len: Option<usize> = None;
                    let mut header_end: Option<usize> = None;
                    loop {
                        let Ok(n) = sock.read(&mut tmp).await else {
                            return;
                        };
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if header_end.is_none() {
                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                header_end = Some(pos + 4);
                                let hdrs = String::from_utf8_lossy(&buf[..pos]);
                                for line in hdrs.lines() {
                                    if let Some((k, v)) = line.split_once(':') {
                                        if k.trim().eq_ignore_ascii_case("content-length") {
                                            content_len = v.trim().parse().ok();
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(hend) = header_end {
                            let expected = content_len.unwrap_or(0);
                            if buf.len() >= hend + expected {
                                break;
                            }
                        }
                    }
                    let raw = String::from_utf8_lossy(&buf).into_owned();
                    reqs_c.lock().push(raw.clone());
                    let cb = Arc::clone(&resp_c.lock());
                    let (status, body) = cb(&raw);
                    let status_text = match status {
                        200 => "200 OK",
                        400 => "400 Bad Request",
                        504 => "504 Gateway Timeout",
                        _ => "500 Internal Server Error",
                    };
                    let reply = format!(
                        "HTTP/1.1 {status_text}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(reply.as_bytes()).await;
                });
            }
        });

        Ok(Self {
            url: format!("http://{addr}"),
            requests,
            responder,
            handle,
        })
    }

    pub fn set_responder(&self, handler: impl Fn(&str) -> (u16, String) + Send + Sync + 'static) {
        *self.responder.lock() = Arc::new(handler);
    }

    pub fn request_count(&self) -> usize {
        self.requests.lock().len()
    }

    pub fn last_request(&self) -> Option<String> {
        self.requests.lock().last().cloned()
    }

    pub fn state(&self) -> Result<Arc<AnalyticsApiState>, Box<dyn std::error::Error>> {
        let client = ClickHouseClient::new(ClickHouseConfig::new(self.url.clone()))?;
        Ok(Arc::new(AnalyticsApiState::new(client)))
    }

    pub fn router(&self) -> Result<Router, Box<dyn std::error::Error>> {
        Ok(analytics_router(self.state()?))
    }
}

impl Drop for MockClickHouse {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

pub const TEST_TENANT_ID: &str = "11111111-1111-1111-1111-111111111111";

pub async fn send_json(
    router: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Result<(StatusCode, String), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method(method).uri(uri);
    for &(k, v) in headers {
        builder = builder.header(k, v);
    }
    let req = if let Some(val) = body {
        builder
            .header("content-type", "application/json")
            .body(Body::from(val.to_string()))?
    } else {
        builder.body(Body::empty())?
    };
    let resp = router.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
}

pub async fn send_json_with_headers(
    router: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Result<(StatusCode, axum::http::HeaderMap, String), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method(method).uri(uri);
    for &(k, v) in headers {
        builder = builder.header(k, v);
    }
    let req = match body {
        Some(val) => builder
            .header("content-type", "application/json")
            .body(Body::from(val.to_string()))?,
        None => builder.body(Body::empty())?,
    };
    let resp = router.clone().oneshot(req).await?;
    let status = resp.status();
    let response_headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await?.to_bytes();
    Ok((
        status,
        response_headers,
        String::from_utf8_lossy(&bytes).into_owned(),
    ))
}

pub async fn send_raw(
    router: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Result<(StatusCode, String), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method(method).uri(uri);
    for &(k, v) in headers {
        builder = builder.header(k, v);
    }
    let req = builder.body(Body::from(body.to_string()))?;
    let resp = router.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
}

pub fn owner_headers() -> [(&'static str, &'static str); 3] {
    [
        ("tenantid", TEST_TENANT_ID),
        ("x-ou-user-id", "22222222-2222-2222-2222-222222222222"),
        ("x-ou-permissions", "ProjectOwner"),
    ]
}

pub fn ndjson(rows: &[Value]) -> String {
    let mut s = String::new();
    for r in rows {
        s.push_str(&r.to_string());
        s.push('\n');
    }
    s
}
