//! The receivers' ports that could not be opened: another program holds one, or this user may
//! not open it. Each is tried again until it opens, and the probe's page names it meanwhile.

use super::open_port::Transport;
use super::ListenAddresses;
use crate::config::ProbeConfig;
use ou_runtime::ShutdownSignal;
use parking_lot::Mutex;
use rustix::io::Errno;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::future::Future;
use std::io;
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinSet;
use tracing::instrument::WithSubscriber;

const TRIED_AGAIN_EVERY: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Receiver {
    SnmpTraps,
    Syslog,
    Flows,
}

/// A port that a receiver listens on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ReceiverPort {
    pub receiver: Receiver,
    pub transport: Transport,
    pub port: u16,
}

impl ReceiverPort {
    fn receiver_name(self) -> &'static str {
        match self.receiver {
            Receiver::SnmpTraps => "SNMP trap receiver",
            Receiver::Syslog => "Syslog receiver",
            Receiver::Flows => "Flow collector",
        }
    }

    /// The log's words for a port that is not open. `npm run doctor` looks for them.
    fn not_open(self, over_ipv6: bool, code: &str) -> String {
        let (name, port) = (self.receiver_name(), self.port);
        match (self.transport, over_ipv6) {
            (Transport::Udp, false) => format!("{name} could not bind UDP port {port} ({code})."),
            (Transport::Udp, true) => format!("{name} could not bind udp6 port {port} ({code})."),
            (Transport::Tcp, false) => {
                format!("{name} could not listen on TCP port {port} ({code}).")
            }
            (Transport::Tcp, true) => {
                format!("{name} could not listen on IPv6 TCP port {port} ({code}).")
            }
        }
    }

    /// What to change, by the settings that this probe is started with. Docker Compose hands its
    /// probes those of config.env.
    fn fix(self, config: &ProbeConfig) -> String {
        let flow_ports = [
            ("NETFLOW_RECEIVER_PORT", config.netflow_receiver_port),
            ("IPFIX_RECEIVER_PORT", config.ipfix_receiver_port),
            ("SFLOW_RECEIVER_PORT", config.sflow_receiver_port),
        ];
        let (ports, zero, enabled) = match self.receiver {
            Receiver::SnmpTraps => (
                vec!["SNMP_TRAP_RECEIVER_PORT"],
                "",
                "SNMP_TRAP_RECEIVER_ENABLED",
            ),
            Receiver::Syslog => (vec!["SYSLOG_RECEIVER_PORT"], "", "SYSLOG_RECEIVER_ENABLED"),
            Receiver::Flows => (
                flow_ports
                    .into_iter()
                    .filter(|(_, port)| *port == self.port)
                    .map(|(setting, _)| setting)
                    .collect(),
                ", or to 0 to close it",
                "NETFLOW_RECEIVER_ENABLED",
            ),
        };
        let (prefix, place, then) = match &config.config_env_prefix {
            Some(prefix) => (prefix.as_str(), " in config.env", ", then run npm start"),
            None => ("PROBE", "", ""),
        };
        let ports: Vec<String> = ports
            .into_iter()
            .map(|setting| format!("{prefix}_{setting}"))
            .collect();
        format!(
            "Fix: set {}{place} to a free port above 1024{zero}, or {prefix}_{enabled}=false to turn this receiver off{then}.",
            ports.join(" or ")
        )
    }
}

/// The system's name for an error, as Node gave it (`EACCES`).
fn code_of(error: &io::Error) -> &'static str {
    match error.raw_os_error().map(Errno::from_raw_os_error) {
        Some(Errno::ACCESS) => "EACCES",
        Some(Errno::ADDRINUSE) => "EADDRINUSE",
        Some(Errno::ADDRNOTAVAIL) => "EADDRNOTAVAIL",
        Some(Errno::AFNOSUPPORT) => "EAFNOSUPPORT",
        Some(Errno::MFILE) => "EMFILE",
        Some(Errno::NFILE) => "ENFILE",
        _ => "EUNKNOWN",
    }
}

#[derive(Debug, Clone, Default)]
pub struct ClosedPorts(Arc<Mutex<BTreeMap<ReceiverPort, &'static str>>>);

impl ClosedPorts {
    /// Opens `port` with `open`, which says too why IPv6 did not open, and has `run` receive on
    /// its sockets in a task of `tasks`. A port that does not open now is tried again until it
    /// does or the probe stops.
    pub async fn listen<S, Opens, Runs>(
        &self,
        tasks: &mut JoinSet<()>,
        shutdown: &ShutdownSignal,
        config: &ProbeConfig,
        port: ReceiverPort,
        open: impl Fn(ListenAddresses) -> Opens + Send + 'static,
        run: impl FnOnce(Vec<S>, ShutdownSignal) -> Runs + Send + 'static,
    ) where
        S: Send + 'static,
        Opens: Future<Output = io::Result<(Vec<S>, Option<io::Error>)>> + Send + 'static,
        Runs: Future<Output = ()> + Send + 'static,
    {
        let (bind_host, fix) = (config.bind_host.clone(), port.fix(config));
        let addresses = move || ListenAddresses::of(&bind_host, port.port);
        let first = match addresses() {
            Ok(addresses) => open(addresses).await,
            Err(error) => Err(error),
        };
        let mut opened = self.note(port, &fix, first);
        let (closed, shutdown) = (self.clone(), shutdown.clone());
        let receives = async move {
            let mut stopped = Box::pin(shutdown.clone().wait());
            let sockets = loop {
                if let Some(sockets) = opened {
                    break sockets;
                }
                tokio::select! {
                    () = &mut stopped => return,
                    () = tokio::time::sleep(TRIED_AGAIN_EVERY) => {}
                }
                let again = match addresses() {
                    Ok(addresses) => open(addresses).await,
                    Err(error) => Err(error),
                };
                opened = closed.note(port, &fix, again);
            };
            run(sockets, shutdown).await;
        };
        tasks.spawn(receives.with_current_subscriber());
    }

    /// Keeps whether the port is open. The log says why it is not once for each reason.
    fn note<S>(
        &self,
        port: ReceiverPort,
        fix: &str,
        opened: io::Result<(Vec<S>, Option<io::Error>)>,
    ) -> Option<Vec<S>> {
        match opened {
            Ok((sockets, ipv6_error)) => {
                self.0.lock().remove(&port);
                tracing::info!(
                    "{} listens on {:?} port {}",
                    port.receiver_name(),
                    port.transport,
                    port.port
                );
                if let Some(error) = ipv6_error {
                    tracing::warn!(
                        "{} This host may not have IPv6. What is sent over IPv4 is still received.",
                        port.not_open(true, code_of(&error))
                    );
                }
                Some(sockets)
            }
            Err(error) => {
                let code = code_of(&error);
                if self.0.lock().insert(port, code) != Some(code) {
                    let privilege = match code {
                        "EACCES" => " A port below 1024 needs the capability NET_BIND_SERVICE.",
                        _ => "",
                    };
                    tracing::error!(
                        "{} What devices send to it is lost; monitoring checks are unaffected. The probe tries again every {} seconds.{privilege} {fix}",
                        port.not_open(false, code),
                        TRIED_AGAIN_EVERY.as_secs()
                    );
                    tracing::debug!(%error, "a receiver's port does not open");
                }
                None
            }
        }
    }

    /// Why the trap receiver's port is not open.
    pub fn of_traps(&self) -> Option<&'static str> {
        let closed = self.0.lock();
        let mut of_traps = closed
            .iter()
            .filter(|(port, _)| port.receiver == Receiver::SnmpTraps);
        of_traps.next().map(|(_, code)| *code)
    }

    /// The other receivers' ports that are not open, as the probe reports them.
    pub fn of_others(&self) -> Vec<Value> {
        let closed = self.0.lock();
        let reported = |(port, code): (&ReceiverPort, &&'static str)| {
            let receiver = match port.receiver {
                Receiver::SnmpTraps => return None,
                Receiver::Syslog => "syslog",
                Receiver::Flows => "flows",
            };
            let protocol = match port.transport {
                Transport::Udp => "udp",
                Transport::Tcp => "tcp",
            };
            Some(json!({
                "receiver": receiver,
                "protocol": protocol,
                "port": port.port,
                "listenError": code,
            }))
        };
        closed.iter().filter_map(reported).collect()
    }
}
