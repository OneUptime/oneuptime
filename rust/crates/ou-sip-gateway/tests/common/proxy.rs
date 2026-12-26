//! A SIP proxy for the tests: it passes on the messages of a call over UDP, and asks to stay on
//! their way (RFC 3261, 16).

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use tokio::task::JoinHandle;

use ou_sip_gateway::sip_message::{
    extract_tag_from_header, parse_sip_message, serialize_sip_request, serialize_sip_response,
    SipMessage,
};

use super::telephone_system::{address_in, branch};
use super::{lock, udp, TestError};

pub struct Proxy {
    pub address: SocketAddr,
    /// The requests it was sent.
    seen: Arc<Mutex<Vec<SipMessage>>>,
    task: JoinHandle<()>,
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Proxy {
    /// One that brings the calls for a number to `next`.
    pub async fn to(next: SocketAddr) -> Result<Self, TestError> {
        let socket = udp().await?;
        let address = socket.local_addr()?;
        let seen = Arc::<Mutex<Vec<SipMessage>>>::default();
        let sees = Arc::clone(&seen);
        let task = tokio::spawn(async move {
            let mut buf = vec![0_u8; 65_536];
            while let Ok((len, _)) = socket.recv_from(&mut buf).await {
                let Ok(mut message) = parse_sip_message(&buf[..len]) else {
                    continue;
                };
                if !message.is_response {
                    lock(&sees).push(message.clone());
                }
                if let Some(to) = passes_on(&mut message, address, next) {
                    let _ = socket.send_to(&written(&message), to).await;
                }
            }
        });
        Ok(Self {
            address,
            seen,
            task,
        })
    }

    /// The first request `method` it was sent.
    pub fn first(&self, method: &str) -> Option<SipMessage> {
        let is_one = |message: &&SipMessage| message.method.as_deref() == Some(method);
        lock(&self.seen).iter().find(is_one).cloned()
    }
}

/// Changes what the proxy at `own` has to change in `message`: where it goes on to.
fn passes_on(message: &mut SipMessage, own: SocketAddr, next: SocketAddr) -> Option<SocketAddr> {
    let own_branch = format!("z9hG4bKproxy{}{}", own.port(), branch(message));
    let is_new = message.method.as_deref() == Some("INVITE")
        && extract_tag_from_header(message.header("to")).is_empty();
    let vias = message.headers.entry("via".to_string()).or_default();
    if message.is_response {
        vias.remove(0);
        return address_in(vias.first()?.split(';').next()?);
    }
    vias.insert(0, format!("SIP/2.0/UDP {own};branch={own_branch}"));

    let routes = message.headers.entry("route".to_string()).or_default();
    if routes.first().and_then(|route| address_in(route)) == Some(own) {
        routes.remove(0);
    }
    let to = routes.first().or(message.request_uri.as_ref());
    let to = to.and_then(|to| address_in(to)).unwrap_or(next);
    if is_new {
        let stays = message
            .headers
            .entry("record-route".to_string())
            .or_default();
        stays.insert(0, format!("<sip:{own};lr>"));
    }
    Some(to)
}

fn written(message: &SipMessage) -> Vec<u8> {
    let headers: Vec<(&str, &str)> = message
        .headers
        .iter()
        .flat_map(|(name, values)| values.iter().map(|value| (name.as_str(), value.as_str())))
        .collect();
    let body = Some(message.body.as_str());
    match (&message.method, &message.request_uri) {
        (Some(method), Some(uri)) => serialize_sip_request(method, uri, &headers, body),
        _ => {
            let reason = message.reason_phrase.as_deref().unwrap_or_default();
            serialize_sip_response(message.code(), reason, &headers, body)
        }
    }
}
