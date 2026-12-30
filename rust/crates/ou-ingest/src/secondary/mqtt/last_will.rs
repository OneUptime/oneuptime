//! The Last Will of a session that ends without a goodbye. The server may learn minutes later that
//! a connection was lost, and by then the device can be back: on another server, or under another
//! client id. It is not offline then, and what it says next may be an hour away. So a sign-in with
//! a Last Will that says that a device is offline is written down for all servers. The device's
//! sessions that were not heard since leave it to that one to say when the device is gone.

use super::readings::read_publish;
use super::{for_log, MqttBroker, MqttSessionAuth, MqttSessionState};
use chrono::Utc;
use ou_cache::CacheError;
use std::time::Duration;

/// How long a sign-in is kept: longer than any session can outlive its connection. The longest
/// keep-alive that MQTT has is 18 hours, and half of it is added.
const KEPT_FOR: Duration = Duration::from_secs(28 * 60 * 60);

/// What a client asks to be published once it is gone: a topic and a payload.
pub(super) type LastWill = (String, Vec<u8>);

/// A sign-in with a Last Will that says that a device is offline.
#[derive(Debug)]
pub(super) struct SignIn {
    /// Where the last such sign-in is kept, of all that are about the device.
    key: String,
    /// When this one was, in microseconds since the epoch.
    at: i64,
}

impl SignIn {
    /// `None` when `will` does not say so, or not of a device that `auth` may speak for.
    fn new(auth: &MqttSessionAuth, (topic, payload): &LastWill, at: i64) -> Option<Self> {
        let published = read_publish(topic, payload, Utc::now()).ok()?;
        let device = published.device;
        if !published.says_offline() || !auth.speaks_for(&device) {
            return None;
        }
        let (project_id, _) = auth.project_and_credential();
        let (fleet, id) = (device.fleet.to_lowercase(), device.id);
        let key = format!("iot-device-signed-in:{project_id}:{fleet}/{id}");
        Some(Self { key, at })
    }
}

/// What the cache answers. Without an answer a Last Will is taken, as if nobody were back.
fn answered<T>(answer: Result<T, CacheError>) -> Option<T> {
    answer
        .map_err(|error| {
            tracing::debug!("MQTT: the sign-ins of the devices are not at hand: {error}")
        })
        .ok()
}

impl MqttBroker {
    /// Writes down that a client signed in `at`, when `will` says that a device is offline.
    pub(super) async fn note_sign_in(
        &self,
        auth: &MqttSessionAuth,
        will: Option<&LastWill>,
        at: i64,
    ) -> Option<SignIn> {
        let sign_in = SignIn::new(auth, will?, at)?;
        let kept = self.cache.set(&sign_in.key, at.to_string(), KEPT_FOR);
        answered(kept.await);
        Some(sign_in)
    }

    /// The session of `sign_in` ends with a goodbye, and will not say any more that its device is
    /// gone. So a session that the device has besides says it again.
    pub(super) async fn forget_sign_in(&self, sign_in: &SignIn) {
        let at = sign_in.at.to_string();
        let forgotten = self.cache.delete_if_value(&sign_in.key, &at);
        answered(forgotten.await);
    }

    /// Takes the Last Will of a session that has ended, unless it says that a device is offline
    /// that has signed in again since the session was last heard.
    pub(super) async fn take_last_will(&self, session: &MqttSessionState) {
        let (Some(auth), Some((topic, payload))) = (&session.auth, &session.will) else {
            return;
        };
        if let Some(sign_in) = &session.sign_in {
            let last = answered(self.cache.get(&sign_in.key).await).flatten();
            let last: Option<i64> = last.and_then(|at| at.parse().ok());
            if last.is_some_and(|at| at > session.last_heard) {
                let topic = for_log(topic);
                tracing::debug!(
                    "MQTT: the Last Will to {topic} is not taken, as its device has signed in again."
                );
                return;
            }
        }
        let client = &session.name;
        let _ = self
            .ingest_publish(auth, client, topic, payload, true)
            .await;
    }
}
