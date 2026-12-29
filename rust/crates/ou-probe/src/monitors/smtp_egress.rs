//! Whether a mail server that does not answer may be hidden from this probe by its provider.
//!
//! Many hosting providers block connections to port 25 of the internet, and behind such a block
//! every mail server looks as if it were down. A probe that cannot send pings may be at such a
//! provider. Before it reports that a public mail server does not answer, it therefore tries
//! some that are always there, unless it was told to ask nothing on the internet
//! (`PROBE_INTERNET_ACCESS_CHECK_ENABLED=false`).

use crate::monitors::network::{connect_host, SystemResolver};
use futures::stream::{FuturesUnordered, StreamExt};
use ou_http_kit::{classify_ip, AddressTier};
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::time::Instant;

/// The port at which mail servers take mail from each other.
pub(super) const SMTP_PORT: u16 = 25;

/// Mail servers that are always there: Google's, Microsoft's and Apple's.
const MAIL_SERVERS: [&str; 3] = [
    "gmail-smtp-in.l.google.com",
    "outlook-com.olc.protection.outlook.com",
    "mx01.mail.icloud.com",
];

/// How long they may take to accept a connection.
const MAIL_SERVER_TIMEOUT: Duration = Duration::from_secs(5);

/// How long it stands that none of them answered.
const SILENCE_STANDS_FOR: Duration = Duration::from_secs(10 * 60);

/// What this probe knows of its way to the mail servers of the internet, shared by every clone.
#[derive(Debug, Clone)]
pub(crate) struct SmtpEgress {
    /// The mail servers it tries.
    mail_servers: Arc<[(String, u16)]>,
    /// Whether an address is on the internet.
    is_public: fn(IpAddr) -> bool,
    /// Whether a mail server there has taken a connection since the probe started.
    has_reached_one: Arc<AtomicBool>,
    /// When it last tried them and none answered. Locked while it does, so that checks that
    /// fail together try them once.
    none_answered_at: Arc<Mutex<Option<Instant>>>,
}

impl Default for SmtpEgress {
    fn default() -> Self {
        let mail_servers = MAIL_SERVERS.map(|host| (host.to_string(), SMTP_PORT));
        Self::trying(mail_servers.to_vec(), |address| {
            classify_ip(address) == AddressTier::Public
        })
    }
}

impl SmtpEgress {
    /// One that tries `mail_servers`, `is_public` telling what is on the internet.
    pub(super) fn trying(mail_servers: Vec<(String, u16)>, is_public: fn(IpAddr) -> bool) -> Self {
        Self {
            mail_servers: mail_servers.into(),
            is_public,
            has_reached_one: Arc::default(),
            none_answered_at: Arc::default(),
        }
    }

    /// Takes note that the mail server at `address` took a connection.
    pub(super) fn note_connection(&self, address: IpAddr) {
        if (self.is_public)(address) {
            self.has_reached_one.store(true, Ordering::Relaxed);
        }
    }

    /// Whether a block by the provider can be why the mail server at `addresses` did not answer:
    /// it is on the internet, and no mail server there has answered this probe.
    pub(super) async fn may_be_blocked(&self, addresses: &[IpAddr]) -> bool {
        if !addresses.iter().all(|&address| (self.is_public)(address)) {
            return false;
        }
        let mut none_answered_at = self.none_answered_at.lock().await;
        if self.has_reached_one.load(Ordering::Relaxed) {
            return false;
        }
        if none_answered_at.is_some_and(|at| at.elapsed() < SILENCE_STANDS_FOR) {
            return true;
        }
        let deadline = Instant::now() + MAIL_SERVER_TIMEOUT;
        let mut tried: FuturesUnordered<_> = self
            .mail_servers
            .iter()
            .map(|(host, port)| connect_host(&SystemResolver, host, *port, deadline))
            .collect();
        while let Some(answer) = tried.next().await {
            if answer.is_ok() {
                self.has_reached_one.store(true, Ordering::Relaxed);
                return false;
            }
        }
        *none_answered_at = Some(Instant::now());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::BoxError;
    use tokio::net::TcpSocket;

    #[tokio::test]
    async fn that_no_mail_server_answers_stands_for_ten_minutes() -> Result<(), BoxError> {
        let socket = TcpSocket::new_v4()?;
        socket.bind("127.0.0.1:0".parse()?)?;
        let server = socket.local_addr()?;
        let mail_servers = vec![(server.ip().to_string(), server.port())];
        let smtp = SmtpEgress::trying(mail_servers, |_| true);
        let silent = [server.ip()];
        assert!(smtp.may_be_blocked(&silent).await);

        let _listener = socket.listen(1)?;
        assert!(smtp.may_be_blocked(&silent).await);
        tokio::time::pause();
        tokio::time::advance(SILENCE_STANDS_FOR).await;
        tokio::time::resume();
        assert!(!smtp.may_be_blocked(&silent).await);
        Ok(())
    }

    #[tokio::test]
    async fn no_provider_blocks_a_private_address() -> Result<(), BoxError> {
        let smtp = SmtpEgress::default();
        for address in ["10.0.0.5", "192.168.1.25", "fd00::25"] {
            assert!(!smtp.may_be_blocked(&[address.parse()?]).await, "{address}");
        }
        Ok(())
    }
}
