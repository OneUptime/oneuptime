//! The SNMP engine ID of a device that is polled over v1 or v2c. The device's SNMPv3 traps name
//! it, and by it the server tells devices apart whose traps come from one address (#11405).
//!
//! Many agents do not show it to a community: Net-SNMP's `systemonly` view, which Debian and
//! Ubuntu begin with, leaves it out. Every agent that sends SNMPv3 traps says it to whoever asks
//! as an SNMPv3 manager does first (RFC 3414, 4), without a name or a key.

use super::*;
use std::sync::Arc;
use tokio::sync::Semaphore;

/// When a device that said its engine ID is asked again.
const ASKED_AGAIN_AFTER: Duration = Duration::from_secs(60 * 60);

/// When one that did not answer is: most of them have no SNMPv3.
const SILENT_ASKED_AGAIN_AFTER: Duration = Duration::from_secs(6 * 60 * 60);

/// How many devices are asked at once, beside the polls.
const MOST_AT_ONCE: usize = 16;

/// Of how many devices it is known what they said.
const MOST_DEVICES: usize = 20_000;

/// The engine IDs of the devices that this probe polls.
pub(super) static ENGINE_IDS: LazyLock<Arc<EngineIds>> = LazyLock::new(Arc::default);

pub(super) struct EngineIds {
    /// By the key that a device's inventory is kept under.
    devices: Mutex<HashMap<String, Asked>>,
    turns: Arc<Semaphore>,
}

/// When a device was asked, and what it said if it answered.
struct Asked {
    at: Instant,
    engine_id: Option<String>,
}

impl Asked {
    fn is_due(&self, now: Instant) -> bool {
        let after = match self.engine_id {
            Some(_) => ASKED_AGAIN_AFTER,
            None => SILENT_ASKED_AGAIN_AFTER,
        };
        now.saturating_duration_since(self.at) >= after
    }
}

impl Default for EngineIds {
    fn default() -> Self {
        Self {
            devices: Mutex::default(),
            turns: Arc::new(Semaphore::new(MOST_AT_ONCE)),
        }
    }
}

impl EngineIds {
    /// What the device at `target`, which `config` polls, said last; `None` for a monitor, which
    /// has no use for it. A device that is due is asked again. Its poll does not wait for that:
    /// the next one knows what it said.
    pub(super) fn of(
        self: &Arc<Self>,
        target: SocketAddr,
        config: &SnmpPollConfig,
        now: Instant,
    ) -> Option<String> {
        let device = config.inventory_cache_key.as_ref()?;
        let mut devices = self.devices.lock();
        let known = devices.get(device);
        let engine_id = known.and_then(|asked| asked.engine_id.clone());
        if known.is_some_and(|asked| !asked.is_due(now)) {
            return engine_id;
        }
        let Ok(turn) = Arc::clone(&self.turns).try_acquire_owned() else {
            return engine_id;
        };
        if devices.len() >= MOST_DEVICES {
            devices.retain(|_, asked| !asked.is_due(now));
        }
        if devices.len() >= MOST_DEVICES {
            return engine_id;
        }
        let asked = Asked {
            at: now,
            engine_id: engine_id.clone(),
        };
        devices.insert(device.clone(), asked);
        drop(devices);
        let (all, device, config) = (Arc::clone(self), device.clone(), config.clone());
        tokio::spawn(async move {
            let engine_id = ask(target, config).await;
            let asked = Asked { at: now, engine_id };
            all.devices.lock().insert(device, asked);
            drop(turn);
        });
        engine_id
    }
}

/// Asks the agent at `target` for its engine ID, once.
async fn ask(target: SocketAddr, device: SnmpPollConfig) -> Option<String> {
    let config = SnmpPollConfig {
        version: SnmpVersion::V3,
        v3_auth: Some(SnmpV3PollAuth {
            security_level: SnmpSecurityLevel::NoAuthNoPriv,
            // A session has a user. This question comes before any, and names none.
            username: "nobody".to_string(),
            auth_protocol: None,
            auth_key: None,
            priv_protocol: None,
            priv_key: None,
            context_name: String::new(),
            engine_id: Vec::new(),
        }),
        ..device
    };
    let mut session = SnmpSession::from_config(target, &config).ok()?;
    let answered = session.discover_v3_engine_if_needed(config.timeout).await;
    if let Err((cause, _)) = answered {
        tracing::debug!(%target, cause, "a device did not say its SNMP engine ID");
    }
    let engine_id = &session.v3_engine_id;
    (5..=32)
        .contains(&engine_id.len())
        .then(|| hex::encode_upper(engine_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{wait_until, SnmpAgent};
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as AtomicOrdering};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What the tests' agent answers a first SNMPv3 request with.
    const OF_THE_AGENT: &str = "80001F8801AA00BB";

    fn described(name: &str) -> Vec<SnmpVarbind> {
        let value = SnmpValue::OctetString(name.as_bytes().to_vec());
        let oid = "1.3.6.1.2.1.1.1.0".to_string();
        vec![SnmpVarbind { oid, value }]
    }

    /// How `device` is polled at `target`, over this version.
    fn polled(target: SocketAddr, version: &str, device: Option<&str>) -> SnmpPollConfig {
        SnmpPollConfig {
            inventory_cache_key: device.map(str::to_string),
            ..SnmpPollConfig::from_json(&json!({
                "snmpVersion": version,
                "hostname": target.ip().to_string(),
                "port": target.port(),
                "communityString": "public",
                "timeout": 2000,
                "retries": 0,
                "oids": [{ "oid": "1.3.6.1.2.1.1.1.0" }],
            }))
        }
    }

    /// The community is not shown it. The poll after the one that asked reports it.
    #[tokio::test]
    async fn a_device_polled_over_v1_or_v2c_is_known_by_its_engine_id() -> TestResult {
        for version in ["1", "2c"] {
            let agent = SnmpAgent::holding(described("core-1")).await?;
            let device = format!("a device over {version} at {}", agent.address);
            let config = polled(agent.address, version, Some(&device));
            let reported = async || {
                let polled = poll_snmp_monitor(&config).await;
                polled.system_info.and_then(|system| system.snmp_engine_id)
            };
            assert_eq!(reported().await, None, "{version}");
            let is_known = || {
                let devices = ENGINE_IDS.devices.lock();
                let asked = devices.get(&device);
                asked.is_some_and(|asked| asked.engine_id.is_some())
            };
            wait_until(&is_known).await?;
            assert_eq!(reported().await.as_deref(), Some(OF_THE_AGENT), "{version}");

            // A monitor of the same agent is no device whose traps are told apart.
            let monitor = polled(agent.address, version, None);
            let checked = poll_snmp_monitor(&monitor).await;
            let system = checked.system_info.ok_or("nothing was read")?;
            assert_eq!(system.snmp_engine_id, None, "{version}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_device_is_asked_again_only_when_it_is_due() -> TestResult {
        static ASKED: AtomicUsize = AtomicUsize::new(0);
        static IS_SILENT: AtomicBool = AtomicBool::new(true);
        let agent = SnmpAgent::holding(described("core-2")).await?;
        agent.ignore(|request| {
            let is_question = request.version == SnmpVersion::V3;
            ASKED.fetch_add(usize::from(is_question), AtomicOrdering::SeqCst);
            is_question && IS_SILENT.load(AtomicOrdering::SeqCst)
        });
        let mut config = polled(agent.address, "2c", Some("core-2"));
        config.timeout = Duration::from_millis(50);
        let known = Arc::new(EngineIds::default());
        let begin = Instant::now();
        let minutes = |minutes: u64| begin + Duration::from_secs(60 * minutes);
        let is_answered = || known.turns.available_permits() == MOST_AT_ONCE;
        for (after, asked, said) in [
            // It does not answer: most devices have no SNMPv3.
            (0, 1, None),
            (5, 1, None),
            (359, 1, None),
            (360, 2, None),
        ] {
            assert_eq!(known.of(agent.address, &config, minutes(after)), said);
            wait_until(&is_answered).await?;
            assert_eq!(ASKED.load(AtomicOrdering::SeqCst), asked, "{after}");
        }

        IS_SILENT.store(false, AtomicOrdering::SeqCst);
        config.timeout = Duration::from_secs(5);
        for (after, asked, said) in [
            (720, 3, None),
            (721, 3, Some(OF_THE_AGENT)),
            (779, 3, Some(OF_THE_AGENT)),
            (780, 4, Some(OF_THE_AGENT)),
        ] {
            let engine_id = known.of(agent.address, &config, minutes(after));
            assert_eq!(engine_id.as_deref(), said, "{after}");
            wait_until(&is_answered).await?;
            assert_eq!(ASKED.load(AtomicOrdering::SeqCst), asked, "{after}");
        }
        Ok(())
    }
}
