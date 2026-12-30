//! Pins `ou_http_kit::request_host` to Node's `RequestHost`: fixtures/request_host.json holds
//! what `normalizeRequestHost` answered, run under Node (jest) on the hosts it lists, and a
//! request's `Host` header is read as Node's HTTP server reads it.

use http::header::HOST;
use http::{HeaderMap, HeaderValue};
use ou_http_kit::request_host::{normalize_request_host, request_host};
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn a_host_is_read_as_node_reads_it() -> TestResult {
    let node: Value = serde_json::from_str(include_str!("../fixtures/request_host.json"))?;
    let cases = node
        .get("normalizeRequestHost")
        .and_then(Value::as_array)
        .ok_or("no answers for normalizeRequestHost")?;
    assert!(!cases.is_empty());
    for case in cases {
        let host = case
            .get(0)
            .and_then(Value::as_str)
            .ok_or_else(|| format!("no host in {case}"))?;
        let answer = case.get(1).and_then(Value::as_str);
        assert_eq!(normalize_request_host(host).as_deref(), answer, "{host:?}");
    }
    Ok(())
}

/// What Node's HTTP server made of these `Host` headers (asked under Node 26): a second
/// `Host` is discarded, each byte of a value is one character (0xA0 a no-break space, which
/// `trim` takes off), and a request with no `Host`, or an empty one, names no host.
#[test]
fn a_requests_host_header_is_read_as_nodes_server_reads_it() -> TestResult {
    let mut headers = HeaderMap::new();
    assert_eq!(request_host(&headers), None);
    headers.insert(HOST, HeaderValue::from_static(""));
    assert_eq!(request_host(&headers), None);
    headers.insert(HOST, HeaderValue::from_static("Status.Acme.Test:8443"));
    headers.append(HOST, HeaderValue::from_static("other.acme.test"));
    assert_eq!(request_host(&headers).as_deref(), Some("status.acme.test"));
    headers.insert(HOST, HeaderValue::from_bytes(b"status.acme.test\xa0")?);
    assert_eq!(request_host(&headers).as_deref(), Some("status.acme.test"));
    headers.insert(HOST, HeaderValue::from_bytes(b"caf\xe9.test")?);
    assert_eq!(request_host(&headers), None);
    Ok(())
}
