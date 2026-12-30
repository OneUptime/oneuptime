//! The pings of the network devices whose polls start together, sent by one `fping`
//! (`NetworkDeviceBatchPing.ts`, #12650).
//!
//! With a `ping` for each poll, a probe of a thousand devices starts a thousand processes a
//! minute. What `fping` says is taken only where it is certain: a device that answered an echo
//! is there, with its round-trip time and its loss. One that answered none is pinged again with
//! `ping`, which says why, and so are one that is polled alone and every device of a probe whose
//! `fping` cannot be used.

use crate::discovery::probe_hosts_fping;
use crate::monitors::ping::{js_prefix, Echoes};
use crate::network_device::DeviceReachabilityCheck;
use futures::future::join_all;
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::oneshot;

/// How long the first device that is to be pinged waits for the others whose polls start with
/// its own.
const TOGETHER: Duration = Duration::from_millis(20);

/// How many echoes each device is sent, and how far apart.
const ECHOES: usize = Echoes::OF_A_POLL.count as usize;
const ECHO_SPACING: Duration = Echoes::OF_A_POLL.spacing;

/// The time between two echoes to different devices: the least that `fping` allows a user who
/// is not root.
const ECHO_INTERVAL: Duration = Duration::from_millis(1);

/// The most devices that one `fping` pings. Their echoes go out in a quarter of a second.
const MAX_DEVICES: usize = 256;

/// How much longer than its echoes need a `fping` may take: a busy probe sends them late.
const GRACE: Duration = Duration::from_secs(5);

/// The most of what `fping` says of an error that the log shows.
const MAX_ERROR_CHARS: usize = 200;

/// The round trip of each echo in milliseconds; `None` for one that got no reply.
type RoundTrips = Vec<Option<f64>>;

/// The devices that wait for a `fping`.
type Devices = BTreeMap<Ipv4Addr, Device>;

#[derive(Debug, Default)]
struct Device {
    /// The polls that wait for its round trips, until these are told.
    polls: Vec<oneshot::Sender<RoundTrips>>,
    /// What came of each echo, by its number, as far as it is known.
    echoes: BTreeMap<usize, Option<f64>>,
}

/// What came of the pings of a device whose poll starts with those of others.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Reached {
    /// It answered an echo.
    Answered(DeviceReachabilityCheck),
    /// It answered none.
    Silent,
    /// No `fping` pinged it, or the one that did does not say how that went.
    NotPinged,
}

/// Pings network devices, those whose polls start together with one `fping`.
#[derive(Debug, Clone)]
pub(crate) struct DevicePings {
    program: Arc<Path>,
    shared: Arc<Shared>,
}

#[derive(Debug, Default)]
struct Shared {
    /// The devices that wait for the next `fping`, by the seconds that a reply is waited for.
    next: Mutex<BTreeMap<u64, Devices>>,
    /// Set once `fping` turns out to be of no use here.
    is_unusable: AtomicBool,
    /// Whether the log says already that a `fping` failed.
    has_told_failure: AtomicBool,
}

impl DevicePings {
    pub(crate) fn new(program: PathBuf) -> Self {
        Self {
            program: program.into(),
            shared: Arc::default(),
        }
    }

    /// Pings `address` together with the devices whose polls start now, and waits `reply_wait`
    /// for each reply. A device that did not answer is to be pinged with `ping`.
    pub(crate) async fn reach(&self, address: Ipv4Addr, reply_wait: Duration) -> Reached {
        if self.shared.is_unusable.load(Ordering::Relaxed) {
            return Reached::NotPinged;
        }
        let whole_seconds = reply_wait.as_secs() + u64::from(reply_wait.subsec_nanos() > 0);
        let reply_wait = whole_seconds.max(1);
        let (poll, round_trips) = oneshot::channel();
        let is_first = {
            let mut next = self.shared.next.lock();
            let devices = next.entry(reply_wait).or_default();
            let is_first = devices.is_empty();
            devices.entry(address).or_default().polls.push(poll);
            is_first
        };
        if is_first {
            let pings = self.clone();
            let run = async move {
                tokio::time::sleep(TOGETHER).await;
                let devices = pings.shared.next.lock().remove(&reply_wait);
                pings.ping(devices.unwrap_or_default(), reply_wait).await;
            };
            tokio::spawn(run);
        }
        match round_trips.await {
            Ok(round_trips) => read_round_trips(&round_trips),
            Err(_) => Reached::NotPinged,
        }
    }

    async fn ping(&self, mut devices: Devices, reply_wait: u64) {
        let mut runs = Vec::new();
        while !devices.is_empty() {
            let next = devices.keys().nth(MAX_DEVICES).copied();
            let left = next.map(|next| devices.split_off(&next));
            let these = std::mem::replace(&mut devices, left.unwrap_or_default());
            // A device that is alone has nothing to share.
            if these.len() > 1 {
                runs.push(self.run_fping(these, Duration::from_secs(reply_wait)));
            }
        }
        join_all(runs).await;
    }

    /// Pings `devices`, and tells each its round trips as soon as they are known. The polls of
    /// those that it cannot tell of are let go of, and ping them with `ping`.
    async fn run_fping(&self, mut devices: Devices, reply_wait: Duration) {
        let sending = ECHO_INTERVAL * u32::try_from(devices.len() * ECHOES).unwrap_or(u32::MAX);
        let limit = sending * 2 + ECHO_SPACING + reply_wait + GRACE;
        let started = Command::new(&*self.program)
            .args(["-4", "-C", &ECHOES.to_string()])
            .args(["-p", &ECHO_SPACING.as_millis().to_string()])
            .args(["-t", &reply_wait.as_millis().to_string()])
            .args(["-i", &ECHO_INTERVAL.as_millis().to_string()])
            .args(devices.keys().map(Ipv4Addr::to_string))
            .env("LANG", "C")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn();
        let mut child = match started {
            Ok(child) => child,
            Err(error) => return self.give_up(&format!("fping could not be started: {error}.")),
        };
        let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
        let run = async {
            let answers = read_answers(stdout, &mut devices);
            let (has_answer, errors) = tokio::try_join!(answers, read_errors(stderr))?;
            let status = child.wait().await.map_err(|error| error.to_string())?;
            // 0: every device answered. 1: some did not.
            match status.code() {
                Some(0 | 1) => Ok(has_answer),
                _ => Err(format!("it ended with {status} and said: {errors}")),
            }
        };
        let ended = tokio::time::timeout(limit, run).await;
        drop(devices);
        match ended.unwrap_or_else(|_| Err("it did not end in time".to_string())) {
            Ok(true) => {}
            Ok(false) => self.give_up_unless_it_hears().await,
            Err(why) if self.shared.has_told_failure.swap(true, Ordering::Relaxed) => {
                tracing::debug!("fping failed: {why}");
            }
            Err(why) => tracing::warn!(
                "fping failed, so the network devices that it was to ping are pinged with ping instead, as they will be whenever it fails: {why}"
            ),
        }
    }

    /// A system may let `fping` send its pings and keep the answers from it. All that it is good
    /// for then is to hold up each poll, so where nobody answers it has to hear the probe itself.
    async fn give_up_unless_it_hears(&self) {
        let itself = [Ipv4Addr::LOCALHOST.to_string()];
        let program = self.program.to_string_lossy();
        if let Err(why) = probe_hosts_fping(&itself, 1, &program).await {
            self.give_up(&why);
        }
    }

    fn give_up(&self, why: &str) {
        if !self.shared.is_unusable.swap(true, Ordering::Relaxed) {
            tracing::info!(
                "{why} This probe pings each network device that it polls with ping, one process a device."
            );
        }
    }
}

/// What the round trips say of their device.
fn read_round_trips(round_trips: &RoundTrips) -> Reached {
    let answered: Vec<f64> = round_trips.iter().copied().flatten().collect();
    if answered.is_empty() {
        return Reached::Silent;
    }
    let (sent, received) = (round_trips.len() as f64, answered.len() as f64);
    let average = answered.iter().sum::<f64>() / received;
    Reached::Answered(DeviceReachabilityCheck {
        is_online: true,
        // To the microsecond, as ping gives its average.
        avg_rtt_ms: Some((average * 1000.0).round() / 1000.0),
        packet_loss_percent: Some((sent - received) / sent * 100.0),
        failure_cause: None,
        resolved_host: None,
        resolved_address: None,
        packets_sent: u32::try_from(round_trips.len()).ok(),
        packets_received: u32::try_from(answered.len()).ok(),
        ping_fallback: None,
    })
}

/// Tells the polls of each device its round trips once all of them are known. Whether any device
/// answered; an error is a line that `fping` should not have written.
async fn read_answers(
    stdout: Option<impl AsyncRead + Unpin>,
    devices: &mut Devices,
) -> Result<bool, String> {
    let Some(stdout) = stdout else {
        return Ok(false);
    };
    let mut has_answer = false;
    let mut lines = BufReader::new(stdout).lines();
    while let Some(line) = lines.next_line().await.map_err(|error| error.to_string())? {
        if line.trim().is_empty() {
            continue;
        }
        let echo = read_echo(&line).filter(|echo| echo.number < ECHOES);
        let of_device = echo.and_then(|echo| Some((devices.get_mut(&echo.device)?, echo)));
        let Some((device, echo)) = of_device else {
            let line = js_prefix(line.trim(), MAX_ERROR_CHARS);
            return Err(format!("it wrote what it was not asked for: \"{line}\""));
        };
        has_answer |= echo.round_trip.is_some();
        device.echoes.insert(echo.number, echo.round_trip);
        if device.echoes.len() == ECHOES {
            let round_trips: RoundTrips = device.echoes.values().copied().collect();
            for poll in std::mem::take(&mut device.polls) {
                let _ = poll.send(round_trips.clone());
            }
        }
    }
    Ok(has_answer)
}

/// The start of what `fping` says of errors. All of it is read, so that `fping` can go on.
async fn read_errors(stderr: Option<impl AsyncRead + Unpin>) -> Result<String, String> {
    let mut errors = Vec::new();
    if let Some(mut stderr) = stderr {
        let read = stderr.read_to_end(&mut errors).await;
        read.map_err(|error| error.to_string())?;
    }
    let errors = String::from_utf8_lossy(&errors);
    Ok(js_prefix(errors.trim(), MAX_ERROR_CHARS))
}

/// What came of one echo.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Echo {
    device: Ipv4Addr,
    number: usize,
    round_trip: Option<f64>,
}

/// A line of `fping -C`: `10.0.0.1 : [0], 64 bytes, 0.52 ms (0.52 avg, 0% loss)`, or
/// `10.0.0.2 : [1], timed out (NaN avg, 100% loss)`. The addresses are padded to one width.
fn read_echo(line: &str) -> Option<Echo> {
    let (device, rest) = line.split_once(" : [")?;
    let (number, outcome) = rest.split_once("], ")?;
    let round_trip = if outcome.starts_with("timed out") {
        None
    } else {
        let (_, time) = outcome.split_once(" bytes, ")?;
        let (time, _) = time.split_once(" ms")?;
        Some(time.parse().ok().filter(|time: &f64| time.is_finite())?)
    };
    Some(Echo {
        device: device.trim().parse().ok()?,
        number: number.parse().ok()?,
        round_trip,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{capture_logs, write_script};
    use tokio::time::Instant;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Notes what it was started with, and pings: the devices whose address ends in 9 answer
    /// nothing, those that end in 8 one echo of two, and all others both.
    const FPING: &str = r#"echo "$*" >> "$0.args"
shift 9
for device in "$@"; do
  case "$device" in
    *.9) echo "$device : [0], timed out (NaN avg, 100% loss)" ;;
    *) echo "$device : [0], 64 bytes, 0.512 ms (0.512 avg, 0% loss)" ;;
  esac
done
for device in "$@"; do
  case "$device" in
    *.8 | *.9) echo "$device : [1], timed out (NaN avg, 100% loss)" ;;
    *) echo "$device : [1], 64 bytes, 0.734 ms (0.623 avg, 0% loss)" ;;
  esac
done
exit 1"#;

    /// Two devices that `fping` said nothing of.
    const NOT_PINGED: [Reached; 2] = [Reached::NotPinged, Reached::NotPinged];

    fn started(dir: &Path) -> std::io::Result<Vec<String>> {
        let args = std::fs::read_to_string(dir.join("fping.args"))?;
        Ok(args.lines().map(str::to_string).collect())
    }

    async fn reach_all(
        pings: &DevicePings,
        devices: impl IntoIterator<Item = [u8; 4]>,
        reply_wait: Duration,
    ) -> Vec<Reached> {
        let devices = devices.into_iter().map(Ipv4Addr::from);
        join_all(devices.map(|device| pings.reach(device, reply_wait))).await
    }

    #[tokio::test]
    async fn devices_whose_polls_start_together_are_pinged_by_one_fping() -> TestResult {
        let dir = tempfile::tempdir()?;
        let pings = DevicePings::new(write_script(dir.path(), "fping", FPING)?);
        let wait = Duration::from_millis(1500);
        // One of them is polled twice at once.
        let devices = [
            [10, 0, 0, 1],
            [10, 0, 0, 9],
            [10, 0, 0, 8],
            [10, 0, 0, 1],
            [10, 0, 0, 10],
        ];
        let read = reach_all(&pings, devices, wait).await;
        assert_eq!(
            started(dir.path())?,
            ["-4 -C 2 -p 1000 -t 2000 -i 1 10.0.0.1 10.0.0.8 10.0.0.9 10.0.0.10"]
        );
        let said: Vec<_> = read
            .iter()
            .map(|read| {
                let Reached::Answered(read) = read else {
                    return None;
                };
                let packets = (read.packets_sent, read.packets_received);
                Some((
                    read.is_online,
                    read.avg_rtt_ms,
                    read.packet_loss_percent,
                    packets,
                ))
            })
            .collect();
        let both = Some((true, Some(0.623), Some(0.0), (Some(2), Some(2))));
        let one = Some((true, Some(0.512), Some(50.0), (Some(2), Some(1))));
        assert_eq!(said, [both, None, one, both, both]);
        assert_eq!(read[1], Reached::Silent);
        Ok(())
    }

    #[tokio::test]
    async fn one_fping_pings_256_devices_and_none_a_device_that_is_alone() -> TestResult {
        let dir = tempfile::tempdir()?;
        let pings = DevicePings::new(write_script(dir.path(), "fping", FPING)?);
        let wait = Duration::from_secs(1);
        let many = (0..=u8::MAX).map(|host| [10, 0, 0, host]);
        let two_more = [[10, 0, 1, 1], [10, 0, 1, 2]];
        let read = reach_all(&pings, many.clone().chain(two_more), wait).await;
        let is_silent = |read: &&Reached| **read == Reached::Silent;
        assert_eq!(read.iter().filter(is_silent).count(), 1, "10.0.0.9");
        assert!(!read.contains(&Reached::NotPinged));
        let mut counts: Vec<usize> = started(dir.path())?
            .iter()
            .map(|args| args.split(' ').count() - 9)
            .collect();
        counts.sort_unstable();
        assert_eq!(counts, [2, 256]);

        std::fs::remove_file(dir.path().join("fping.args"))?;
        // The one that is left over, and one that is polled on its own.
        let read = reach_all(&pings, many.chain([[10, 0, 1, 1]]), wait).await;
        assert_eq!(read[256], Reached::NotPinged);
        let alone = pings.reach([10, 0, 0, 1].into(), wait).await;
        assert_eq!(alone, Reached::NotPinged);
        assert_eq!(started(dir.path())?.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_device_that_answers_is_not_held_up_by_one_that_does_not() -> TestResult {
        let dir = tempfile::tempdir()?;
        let script = r#"for echo in 0 1; do
  echo "10.0.0.1  : [$echo], 64 bytes, 1.000e+01 ms (10.0 avg, 0% loss)"
done
sleep 20"#;
        let pings = DevicePings::new(write_script(dir.path(), "fping", script)?);
        let wait = Duration::from_secs(5);
        let silent = pings.clone();
        let silent = tokio::spawn(async move { silent.reach([10, 0, 0, 10].into(), wait).await });
        let asked = Instant::now();
        let Reached::Answered(read) = pings.reach([10, 0, 0, 1].into(), wait).await else {
            return Err("no answer".into());
        };
        assert_eq!(read.avg_rtt_ms, Some(10.0));
        assert!(asked.elapsed() < Duration::from_secs(10));
        assert!(!silent.is_finished());
        silent.abort();
        Ok(())
    }

    #[tokio::test]
    async fn an_fping_that_fails_leaves_its_devices_to_ping_and_is_told_of_once() -> TestResult {
        let answered = "10.0.0.1 : [0], 64 bytes, 0.5 ms (0.5 avg, 0% loss)";
        for (script, why) in [
            (
                "echo '10.0.0.7 : [0], 64 bytes, 0.5 ms (0.5 avg, 0% loss)'".to_string(),
                "it wrote what it was not asked for",
            ),
            (
                "echo '10.0.0.1 : [2], timed out (NaN avg, 100% loss)'".to_string(),
                "it wrote what it was not asked for",
            ),
            (
                format!("echo '{answered}'; echo '10.0.0.1 is alive'; sleep 20"),
                "it wrote what it was not asked for: \"10.0.0.1 is alive\"",
            ),
            (
                format!("echo '{answered}'; echo 'fping: no socket' >&2; exit 4"),
                "it ended with exit status: 4 and said: fping: no socket",
            ),
        ] {
            let dir = tempfile::tempdir()?;
            let pings = DevicePings::new(write_script(dir.path(), "fping", &script)?);
            let (logs, _guard) = capture_logs();
            let devices = [[10, 0, 0, 1], [10, 0, 0, 2]];
            for _ in 0..2 {
                let read = reach_all(&pings, devices, Duration::from_secs(1)).await;
                assert_eq!(read, NOT_PINGED, "{script}");
            }
            assert_eq!(logs.count("WARN"), 1, "{script}");
            let told = format!("as they will be whenever it fails: {why}");
            assert_eq!(logs.count(&told), 1, "{logs:?}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_fping_that_cannot_be_used_is_not_started_again() -> TestResult {
        let dir = tempfile::tempdir()?;
        let devices = [[10, 0, 0, 19], [10, 0, 0, 29]];
        let wait = Duration::from_secs(1);
        let missing = DevicePings::new(dir.path().join("fping"));
        assert_eq!(reach_all(&missing, devices, wait).await, NOT_PINGED);
        write_script(dir.path(), "fping", FPING)?;
        assert_eq!(reach_all(&missing, devices, wait).await, NOT_PINGED);
        assert!(started(dir.path()).is_err());

        // Nobody answers this one, not even the probe itself.
        let deaf = "echo \"$*\" >> \"$0.args\"\nexit 1";
        let deaf = DevicePings::new(write_script(dir.path(), "fping", deaf)?);
        let is_unusable = || deaf.shared.is_unusable.load(Ordering::Relaxed);
        assert_eq!(reach_all(&deaf, devices, wait).await, NOT_PINGED);
        let asked = Instant::now();
        while !is_unusable() {
            assert!(asked.elapsed() < Duration::from_secs(20));
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let runs = started(dir.path())?.len();
        assert_eq!(reach_all(&deaf, devices, wait).await, NOT_PINGED);
        assert_eq!(started(dir.path())?.len(), runs);
        Ok(())
    }

    #[test]
    fn an_echo_is_read_as_fping_writes_it() {
        let echo = |device: [u8; 4], number, round_trip| {
            Some(Echo {
                device: device.into(),
                number,
                round_trip,
            })
        };
        for (line, expected) in [
            (
                "192.168.100.200 : [0], 64 bytes, 0.52 ms (0.52 avg, 0% loss)",
                echo([192, 168, 100, 200], 0, Some(0.52)),
            ),
            (
                "10.0.0.1        : [1], 64 bytes, 1500 ms (751 avg, 0% loss)",
                echo([10, 0, 0, 1], 1, Some(1500.0)),
            ),
            (
                "10.0.0.2 : [1], timed out (NaN avg, 100% loss)",
                echo([10, 0, 0, 2], 1, None),
            ),
            ("10.0.0.2 : [1], 64 bytes, NaN ms (NaN avg, 0% loss)", None),
            ("10.0.0.2 : - 0.61", None),
            (
                "switch-1 : [0], 64 bytes, 0.52 ms (0.52 avg, 0% loss)",
                None,
            ),
        ] {
            assert_eq!(read_echo(line), expected, "{line}");
        }
    }
}
