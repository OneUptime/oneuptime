//! The open MQTT sessions by their clients' ids. A client that connects again has lost the
//! connection it had, which the server may not know yet. Its older session is ended first and the
//! Last Will of that one taken, so all that the client says from then on is newer.

use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::watch;

/// The id a client connects with. It counts within the client's project.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct ClientKey {
    project_id: String,
    client_id: String,
}

impl ClientKey {
    pub(super) fn new(project_id: &str, client_id: &str) -> Self {
        Self {
            project_id: project_id.to_ascii_lowercase(),
            client_id: client_id.to_string(),
        }
    }
}

/// The open sessions of a broker, over TCP and over WebSocket.
#[derive(Debug, Default)]
pub(super) struct ClientSessions(Mutex<Open>);

#[derive(Debug, Default)]
struct Open {
    last_number: u64,
    by_client: HashMap<ClientKey, Vec<OpenSession>>,
}

/// An open session as a newer one of its client sees it.
#[derive(Debug)]
struct OpenSession {
    number: u64,
    /// The device credential it signed in with; `None` for an ingestion key.
    credential_id: Option<String>,
    /// Tells it that a newer one replaces it.
    replace: watch::Sender<bool>,
    /// Closed once it has ended.
    ended: watch::Receiver<()>,
}

impl OpenSession {
    /// Whether a newer one that signed in with the device credential `credential_id`, or for
    /// `None` with an ingestion key, may end it. An ingestion key speaks for its whole project,
    /// but a device's credential for that device alone: it ends no session that signed in with
    /// anything else.
    fn ends_for(&self, credential_id: Option<&str>) -> bool {
        credential_id.is_none() || self.credential_id.as_deref() == credential_id
    }
}

/// A client's session, open until this is dropped. Its Last Will is taken before that.
#[derive(Debug)]
pub(super) struct ClientSession {
    sessions: Arc<ClientSessions>,
    client: ClientKey,
    number: u64,
    replaced: watch::Receiver<bool>,
    /// The ends of the older sessions that this one replaces.
    older: Vec<watch::Receiver<()>>,
    /// Its drop is what tells a newer session that this one has ended.
    _open: watch::Sender<()>,
}

impl ClientSessions {
    /// Whether [`open`](Self::open) would tell an older session of `client` to end.
    pub(super) fn has_older(&self, client: &ClientKey, credential_id: Option<&str>) -> bool {
        let open = self.0.lock();
        let mut of_client = open.by_client.get(client).into_iter().flatten();
        of_client.any(|session| session.ends_for(credential_id))
    }

    /// Opens a session of `client`, signed in with the device credential `credential_id` or, for
    /// `None`, with an ingestion key, and tells the client's older sessions to end that it may
    /// end.
    pub(super) fn open(
        self: &Arc<Self>,
        client: ClientKey,
        credential_id: Option<&str>,
    ) -> ClientSession {
        let (replace, replaced) = watch::channel(false);
        let (opened, ended) = watch::channel(());
        let mut open = self.0.lock();
        open.last_number += 1;
        let number = open.last_number;
        let of_client = open.by_client.entry(client.clone()).or_default();
        let mut older = Vec::new();
        for session in of_client.iter() {
            if session.ends_for(credential_id) {
                session.replace.send_replace(true);
                older.push(session.ended.clone());
            }
        }
        of_client.push(OpenSession {
            number,
            credential_id: credential_id.map(str::to_string),
            replace,
            ended,
        });
        drop(open);
        ClientSession {
            sessions: Arc::clone(self),
            client,
            number,
            replaced,
            older,
            _open: opened,
        }
    }
}

impl ClientSession {
    /// Whether it replaces an older session of its client.
    pub(super) fn has_older(&self) -> bool {
        !self.older.is_empty()
    }

    /// Waits until the older sessions it replaces have ended. `false` when a newer session of the
    /// client replaced this one meanwhile.
    pub(super) async fn older_ones_ended(&mut self) -> bool {
        let Self {
            older, replaced, ..
        } = self;
        let all_ended = async {
            for session in older {
                while session.changed().await.is_ok() {}
            }
        };
        tokio::select! {
            biased;
            () = turns_true(replaced) => false,
            () = all_ended => true,
        }
    }

    /// Returns once a newer session of the client replaces this one.
    pub(super) async fn is_replaced(&mut self) {
        turns_true(&mut self.replaced).await;
    }
}

/// Returns once `told` is true, and never when nobody is left to say it.
pub(super) async fn turns_true(told: &mut watch::Receiver<bool>) {
    if told.wait_for(|told| *told).await.is_err() {
        std::future::pending::<()>().await;
    }
}

impl Drop for ClientSession {
    fn drop(&mut self) {
        let mut open = self.sessions.0.lock();
        if let Some(of_client) = open.by_client.get_mut(&self.client) {
            of_client.retain(|session| session.number != self.number);
            if of_client.is_empty() {
                open.by_client.remove(&self.client);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    fn is_ready<T>(future: impl Future<Output = T>) -> Option<T> {
        match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(value) => Some(value),
            Poll::Pending => None,
        }
    }

    #[test]
    fn a_session_waits_for_the_older_ones_of_its_client_that_it_may_end() {
        let sessions = Arc::new(ClientSessions::default());
        let door = || ClientKey::new("proj-1", "door");
        let mut first = sessions.open(door(), None);
        let mut elsewhere = sessions.open(ClientKey::new("proj-2", "door"), None);
        assert!(!first.has_older() && !elsewhere.has_older());

        // A device's credential ends the sessions of that credential, and no other's.
        let mut device = sessions.open(door(), Some("credential-1"));
        let mut other_device = sessions.open(door(), Some("credential-2"));
        assert!(!device.has_older() && !other_device.has_older());
        let mut device_again = sessions.open(door(), Some("credential-1"));
        assert_eq!(is_ready(device.is_replaced()), Some(()));
        assert_eq!(is_ready(device_again.older_ones_ended()), None);
        assert_eq!(is_ready(first.is_replaced()), None);
        assert_eq!(is_ready(other_device.is_replaced()), None);

        // An ingestion key ends them all, and waits for each, those that were ending before it too.
        let mut newest = sessions.open(door(), None);
        for older in [&mut first, &mut other_device, &mut device_again] {
            assert_eq!(is_ready(older.is_replaced()), Some(()));
        }
        assert_eq!(is_ready(elsewhere.is_replaced()), None);
        // One that waits itself is replaced: it is not answered.
        assert_eq!(is_ready(device_again.older_ones_ended()), Some(false));
        let older = newest.older.clone();
        assert_eq!(older.len(), 4);
        for (ended, session) in [first, device, other_device, device_again]
            .into_iter()
            .enumerate()
        {
            let gone = older
                .iter()
                .filter(|session| session.has_changed().is_err());
            assert_eq!(gone.count(), ended);
            drop(session);
        }
        assert_eq!(is_ready(newest.older_ones_ended()), Some(true));
        assert_eq!(is_ready(newest.is_replaced()), None);

        drop((newest, elsewhere));
        assert!(sessions.0.lock().by_client.is_empty());
    }
}
