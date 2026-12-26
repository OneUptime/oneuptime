//! The addresses that the DNS names of devices lead to.
//!
//! A device can be added by a DNS name. What a probe hears from an address - SNMP traps, syslog,
//! flows - is then the device's when its name leads there, as the server's own resolver says. DNS
//! is late, or silent, just when something in the network is down and the traps come. So:
//!
//! - an answer counts for [`COUNTS_FOR`], and as long again while the name is looked up anew
//!   behind those who ask for it: a name in use makes nobody wait;
//! - an older one counts while no new one is to be had, for [`COUNTS_WITHOUT_A_NEW_ONE`]: who asks
//!   waits for the new one first;
//! - a look-up that its asker does not wait for any longer goes on, and the next one has its
//!   answer;
//! - a name without an address, or without an answer, is looked up again after
//!   [`ASKED_AGAIN_AFTER`].

use crate::snmp_trap_routing::canonicalize_ip_or_host;
use async_trait::async_trait;
use ou_runtime::job_places::WaitsOutside;
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::io;
use std::net::IpAddr;
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::sync::{watch, Semaphore};
use tokio::time::{timeout, timeout_at, Instant};

/// How long an answer counts as it is.
const COUNTS_FOR: Duration = Duration::from_secs(5 * 60);

/// How long the last answer goes on counting while no new one is to be had (RFC 8767 advises one
/// to three days).
const COUNTS_WITHOUT_A_NEW_ONE: Duration = Duration::from_secs(24 * 60 * 60);

/// How soon a name is looked up again that has no address, or that nobody answered for.
const ASKED_AGAIN_AFTER: Duration = Duration::from_secs(30);

/// How long the first answer for a name is worth waiting for. A name that has had none for longer
/// is one that leads nowhere.
const FIRST_ANSWER_MAY_TAKE: Duration = Duration::from_secs(10 * 60);

/// How long a trap, or a batch of what a probe forwards, waits for the names of devices.
const WAITS_FOR_NAMES: Duration = Duration::from_secs(5);

/// How many names of one probe's devices are looked up at a time, and how many in all: a look-up
/// holds a thread, which the rest of the server needs too.
const LOOK_UPS_OF_A_PROBE: usize = 2;
const LOOK_UPS_AT_ONCE: usize = 32;

/// The longest that a look-up is waited for by those behind it. The system asks each name server
/// for five seconds, twice.
const LONGEST_LOOK_UP: Duration = Duration::from_secs(30);

/// How many names are remembered.
const MOST_NAMES: usize = 100_000;

/// Says which addresses a name has.
#[async_trait]
pub trait NameResolver: Send + Sync {
    /// The addresses of `name`; the error of the system's resolver when it has none, or when
    /// nobody answered.
    async fn addresses_of(&self, name: &str) -> io::Result<Vec<IpAddr>>;
}

/// The resolver of the machine.
struct SystemResolver;

#[async_trait]
impl NameResolver for SystemResolver {
    async fn addresses_of(&self, name: &str) -> io::Result<Vec<IpAddr>> {
        let found = tokio::net::lookup_host((name, 0)).await?;
        Ok(found.map(|address| address.ip()).collect())
    }
}

/// Whether the resolver says that there is no such name, or that it has no address, and not that
/// nobody answered. The system tells the two apart in words only: those of glibc, macOS and musl.
fn is_no_such_name(error: &io::Error) -> bool {
    let words = error.to_string();
    [
        "not known",
        "No address associated",
        "does not resolve",
        "no usable address",
    ]
    .iter()
    .any(|known| words.contains(known))
}

/// What is known of a name.
#[derive(Debug, Default)]
struct KnownName {
    /// Its addresses by the last answer: none when that said that it has none.
    addresses: Vec<String>,
    answered_at: Option<Instant>,
    /// Since when it is asked for and nobody answers.
    unanswered_since: Option<Instant>,
    /// When it may be looked up again after nobody answered.
    ask_again_at: Option<Instant>,
    /// Closed when the look-up on its way is over.
    look_up: Option<watch::Receiver<()>>,
}

/// Whether a name is to be looked up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LookUp {
    /// Its last answer is fresh.
    No,
    /// Its last answer counts meanwhile.
    Behind,
    /// Before anything is said of it.
    First,
}

impl KnownName {
    fn age(&self, now: Instant) -> Option<Duration> {
        self.answered_at.map(|at| now.duration_since(at))
    }

    fn needs(&self, now: Instant) -> LookUp {
        let is_nowhere = self.addresses.is_empty();
        match self.age(now) {
            Some(age) if is_nowhere && age < ASKED_AGAIN_AFTER => LookUp::No,
            Some(age) if !is_nowhere && age < COUNTS_FOR => LookUp::No,
            Some(age) if !is_nowhere && age < 2 * COUNTS_FOR => LookUp::Behind,
            _ => LookUp::First,
        }
    }

    /// The look-up on its way. One whose task ended with its runtime is none.
    fn on_its_way(&self) -> Option<watch::Receiver<()>> {
        self.look_up
            .clone()
            .filter(|look_up| look_up.has_changed().is_ok())
    }

    /// Its addresses, unless nobody knows them.
    fn counting(&self, now: Instant) -> Option<&[String]> {
        let counts = self.age(now)? < COUNTS_WITHOUT_A_NEW_ONE;
        counts.then_some(self.addresses.as_slice())
    }

    /// Whether nobody answered for it yet and an answer is still worth waiting for.
    fn is_awaited(&self, now: Instant) -> bool {
        self.counting(now).is_none()
            && self
                .unanswered_since
                .is_some_and(|since| now.duration_since(since) < FIRST_ANSWER_MAY_TAKE)
    }

    fn answered(&mut self, found: Vec<IpAddr>, now: Instant) {
        let mut addresses: Vec<String> = Vec::new();
        for address in found {
            let address = canonicalize_ip_or_host(&address.to_string());
            if !addresses.contains(&address) {
                addresses.push(address);
            }
        }
        *self = Self {
            addresses,
            answered_at: Some(now),
            ..Self::default()
        };
    }
}

/// What names lead to, as far as somebody knows.
#[derive(Debug, Default)]
pub(crate) struct ResolvedNames {
    /// The addresses of each, by the name in lower case.
    pub(crate) addresses: HashMap<String, Vec<String>>,
    /// Those that nobody answered for yet, but may.
    pub(crate) awaited: HashSet<String>,
}

/// The DNS names of devices.
pub struct DeviceNames {
    resolver: Arc<dyn NameResolver>,
    patience: Duration,
    known: Mutex<HashMap<String, KnownName>>,
    turns: Semaphore,
}

impl fmt::Debug for DeviceNames {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceNames")
            .field("patience", &self.patience)
            .finish_non_exhaustive()
    }
}

/// Those of this server, which all that it does share.
static OF_THIS_SERVER: LazyLock<Arc<DeviceNames>> =
    LazyLock::new(|| DeviceNames::new(Arc::new(SystemResolver), WAITS_FOR_NAMES));

/// The addresses that DNS names lead to, by the name in lower case, as this server finds the
/// devices by that a trap may come from. A name that nobody answered for within `budget` is left
/// out; its look-up goes on, for the next who asks.
pub async fn resolve_hostnames<'a>(
    hostnames: impl IntoIterator<Item = &'a str>,
    budget: Duration,
) -> HashMap<String, Vec<String>> {
    let names = DeviceNames::of_this_server();
    let until = Instant::now() + budget;
    names.resolve(hostnames, until).await.addresses
}

impl DeviceNames {
    /// Names that `resolver` looks up, for which those who need them wait as long as `patience`.
    pub fn new(resolver: Arc<dyn NameResolver>, patience: Duration) -> Arc<Self> {
        Arc::new(Self {
            resolver,
            patience,
            known: Mutex::default(),
            turns: Semaphore::new(LOOK_UPS_AT_ONCE),
        })
    }

    pub(crate) fn of_this_server() -> Arc<Self> {
        Arc::clone(&OF_THIS_SERVER)
    }

    /// How long who needs the names waits for them.
    pub(crate) fn patience(&self) -> Duration {
        self.patience
    }

    /// What `hostnames` lead to, as far as it is known at `until`. What is an address, or nothing,
    /// is no name.
    pub(crate) async fn resolve<'a>(
        self: &Arc<Self>,
        hostnames: impl IntoIterator<Item = &'a str>,
        until: Instant,
    ) -> ResolvedNames {
        let mut asked: HashSet<String> = HashSet::new();
        let mut names: Vec<String> = Vec::new();
        for hostname in hostnames {
            let name = canonicalize_ip_or_host(hostname);
            let is_name = !name.is_empty() && name.parse::<IpAddr>().is_err();
            if is_name && asked.insert(name.clone()) {
                names.push(name);
            }
        }
        let look_ups = self.look_ups_of(&names);
        if !look_ups.is_empty() {
            let are_over = async {
                for mut look_up in look_ups {
                    while look_up.changed().await.is_ok() {}
                }
            };
            // Those that are not over by then are answered for the next who asks.
            let _ = timeout_at(until, are_over).outside().await;
        }
        self.known_of(names)
    }

    fn known_of(&self, names: Vec<String>) -> ResolvedNames {
        let now = Instant::now();
        let known = self.known.lock();
        let mut resolved = ResolvedNames::default();
        for name in names {
            let Some(of_name) = known.get(&name) else {
                continue;
            };
            if let Some(addresses) = of_name.counting(now) {
                resolved.addresses.insert(name, addresses.to_vec());
            } else if of_name.is_awaited(now) {
                resolved.awaited.insert(name);
            }
        }
        resolved
    }

    /// Has the names looked up that need it, in their order. Returns the look-ups, new ones and
    /// those on their way, that something of a name can only be said after.
    fn look_ups_of(self: &Arc<Self>, names: &[String]) -> Vec<watch::Receiver<()>> {
        let now = Instant::now();
        let mut waited_for = Vec::new();
        let mut new = VecDeque::new();
        {
            let mut known = self.known.lock();
            for name in names {
                if !known.contains_key(name) {
                    make_room(&mut known, now);
                }
                let of_name = known.entry(name.clone()).or_default();
                let needs = of_name.needs(now);
                if needs == LookUp::No {
                    continue;
                }
                let look_up = match of_name.on_its_way() {
                    Some(look_up) => look_up,
                    None if of_name.ask_again_at.is_some_and(|at| now < at) => continue,
                    None => {
                        let (over, look_up) = watch::channel(());
                        of_name.look_up = Some(look_up.clone());
                        of_name.unanswered_since.get_or_insert(now);
                        new.push_back((name.clone(), over));
                        look_up
                    }
                };
                if needs == LookUp::First {
                    waited_for.push(look_up);
                }
            }
        }
        let new = Arc::new(Mutex::new(new));
        let workers = new.lock().len().min(LOOK_UPS_OF_A_PROBE);
        for _ in 0..workers {
            let (names, new) = (Arc::clone(self), Arc::clone(&new));
            tokio::spawn(async move {
                loop {
                    let next = new.lock().pop_front();
                    let Some((name, over)) = next else {
                        return;
                    };
                    names.look_up(name).await;
                    drop(over);
                }
            });
        }
        waited_for
    }

    async fn look_up(&self, name: String) {
        let turn = self.turns.acquire().await;
        let answer = timeout(LONGEST_LOOK_UP, self.resolver.addresses_of(&name)).await;
        drop(turn);
        let now = Instant::now();
        let mut known = self.known.lock();
        let of_name = known.entry(name).or_default();
        match answer {
            Ok(Ok(found)) => of_name.answered(found, now),
            Ok(Err(error)) if is_no_such_name(&error) => of_name.answered(Vec::new(), now),
            Ok(Err(_)) | Err(_) => {
                of_name.look_up = None;
                of_name.ask_again_at = Some(now + ASKED_AGAIN_AFTER);
            }
        }
    }
}

/// Forgets names that nobody asked for lately, when there are too many for one more.
fn make_room(known: &mut HashMap<String, KnownName>, now: Instant) {
    if known.len() < MOST_NAMES {
        return;
    }
    known.retain(|_, name| {
        name.look_up.is_some() || name.age(now).is_some_and(|age| age < COUNTS_FOR)
    });
    if known.len() >= MOST_NAMES {
        known.retain(|_, name| name.look_up.is_some());
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const SWITCH: &str = "switch-1.example.com";

    /// What a resolver says when nobody answers it.
    pub(crate) const SILENCE: &str =
        "failed to lookup address information: Temporary failure in name resolution";

    /// DNS that answers a look-up as it is told, and as late.
    #[derive(Default)]
    pub(crate) struct ScriptedDns {
        script: Mutex<ScriptOfDns>,
    }

    #[derive(Default)]
    struct ScriptOfDns {
        answers: HashMap<String, (Duration, Result<&'static str, &'static str>)>,
        asked: Vec<String>,
        at_once: usize,
        most_at_once: usize,
    }

    impl ScriptedDns {
        /// From now on `name` has `answer`, an address or the words of an error, after `delay`.
        pub(crate) fn says(
            &self,
            name: &str,
            delay: Duration,
            answer: Result<&'static str, &'static str>,
        ) {
            let answers = &mut self.script.lock().answers;
            answers.insert(name.to_string(), (delay, answer));
        }

        /// What was looked up since the last time.
        fn asked(&self) -> Vec<String> {
            std::mem::take(&mut self.script.lock().asked)
        }
    }

    #[async_trait]
    impl NameResolver for ScriptedDns {
        async fn addresses_of(&self, name: &str) -> io::Result<Vec<IpAddr>> {
            let (delay, answer) = {
                let mut script = self.script.lock();
                script.asked.push(name.to_string());
                script.at_once += 1;
                script.most_at_once = script.most_at_once.max(script.at_once);
                let told = script.answers.get(name).copied();
                told.unwrap_or((Duration::ZERO, Err("Name or service not known")))
            };
            tokio::time::sleep(delay).await;
            self.script.lock().at_once -= 1;
            let address = answer.map_err(io::Error::other)?;
            address.parse().map(|ip| vec![ip]).map_err(io::Error::other)
        }
    }

    fn seconds(number: u64) -> Duration {
        Duration::from_secs(number)
    }

    fn names() -> (Arc<ScriptedDns>, Arc<DeviceNames>) {
        let dns = Arc::new(ScriptedDns::default());
        let names = DeviceNames::new(dns.clone(), WAITS_FOR_NAMES);
        (dns, names)
    }

    /// The addresses of `name`: `None` when nobody answered. And how long that took.
    async fn ask(names: &Arc<DeviceNames>, name: &str) -> (Option<Vec<String>>, Duration) {
        let asked_at = Instant::now();
        let resolved = names.resolve([name], asked_at + names.patience()).await;
        (resolved.addresses.get(name).cloned(), asked_at.elapsed())
    }

    fn at(address: &str) -> Option<Vec<String>> {
        Some(vec![address.to_string()])
    }

    #[tokio::test(start_paused = true)]
    async fn an_address_counts_until_there_is_a_new_one() {
        let (dns, names) = names();
        dns.says(SWITCH, Duration::ZERO, Ok("10.0.0.1"));
        let written = [" Switch-1.Example.com ", SWITCH];
        let resolved = names.resolve(written, Instant::now() + WAITS_FOR_NAMES);
        assert_eq!(
            resolved.await.addresses.get(SWITCH),
            at("10.0.0.1").as_ref()
        );
        assert_eq!(dns.asked(), [SWITCH]);

        // For five minutes nobody is asked. Then the name is, behind who needs it, and the answer
        // that came is the next one's.
        dns.says(SWITCH, seconds(1), Ok("10.0.0.2"));
        tokio::time::advance(COUNTS_FOR - seconds(1)).await;
        assert_eq!(ask(&names, SWITCH).await.0, at("10.0.0.1"));
        assert!(dns.asked().is_empty());
        tokio::time::advance(seconds(1)).await;
        assert_eq!(ask(&names, SWITCH).await, (at("10.0.0.1"), Duration::ZERO));
        tokio::time::sleep(seconds(2)).await;
        assert_eq!(ask(&names, SWITCH).await.0, at("10.0.0.2"));
        assert_eq!(dns.asked(), [SWITCH]);

        // While nobody answers, it stays, and the name is asked for every thirty seconds.
        dns.says(SWITCH, seconds(7), Err(SILENCE));
        tokio::time::advance(COUNTS_FOR).await;
        for _ in 0..100 {
            assert_eq!(ask(&names, SWITCH).await.0, at("10.0.0.2"));
            tokio::time::sleep(seconds(10)).await;
        }
        let asked = dns.asked().len();
        assert!((20..=34).contains(&asked), "asked for {asked} times");

        // A name that is gone has no address any longer.
        dns.says(SWITCH, Duration::ZERO, Err("Name or service not known"));
        tokio::time::sleep(seconds(40)).await;
        assert_eq!(ask(&names, SWITCH).await.0, Some(Vec::new()));
    }

    #[tokio::test(start_paused = true)]
    async fn an_old_address_counts_for_a_day_when_nobody_answers() {
        let (dns, names) = names();
        dns.says(SWITCH, Duration::ZERO, Ok("10.0.0.1"));
        assert_eq!(ask(&names, SWITCH).await.0, at("10.0.0.1"));
        // Nobody asked for hours. DNS says a new address, but late.
        dns.says(SWITCH, seconds(8), Ok("10.0.0.2"));
        tokio::time::advance(seconds(6 * 60 * 60)).await;
        assert_eq!(
            ask(&names, SWITCH).await,
            (at("10.0.0.1"), WAITS_FOR_NAMES),
            "the new one is waited for"
        );
        assert_eq!(ask(&names, SWITCH).await, (at("10.0.0.2"), seconds(3)));

        dns.says(SWITCH, Duration::ZERO, Err(SILENCE));
        tokio::time::advance(COUNTS_WITHOUT_A_NEW_ONE - seconds(1)).await;
        assert_eq!(ask(&names, SWITCH).await.0, at("10.0.0.2"));
        tokio::time::advance(seconds(1)).await;
        assert_eq!(ask(&names, SWITCH).await.0, None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_look_up_that_is_late_is_not_lost() {
        let (dns, names) = names();
        dns.says(SWITCH, seconds(4), Ok("10.0.0.1"));
        assert_eq!(ask(&names, SWITCH).await, (at("10.0.0.1"), seconds(4)));

        let late = "switch-2.example.com";
        dns.says(late, seconds(7), Ok("10.0.0.2"));
        let until = Instant::now() + WAITS_FOR_NAMES;
        let (one, other) = tokio::join!(names.resolve([late], until), names.resolve([late], until));
        for resolved in [one, other] {
            assert_eq!(resolved.awaited, HashSet::from([late.to_string()]));
            assert!(resolved.addresses.is_empty());
        }
        assert_eq!(ask(&names, late).await, (at("10.0.0.2"), seconds(2)));
        assert_eq!(dns.asked(), [SWITCH, late], "one look-up for all who ask");
    }

    #[tokio::test(start_paused = true)]
    async fn a_name_without_an_address_is_asked_for_again_after_thirty_seconds() {
        for no_address in ["Name or service not known", SILENCE] {
            let (dns, names) = names();
            let is_answered = no_address != SILENCE;
            dns.says(SWITCH, Duration::ZERO, Err(no_address));
            assert_eq!(ask(&names, SWITCH).await.0.is_some(), is_answered);
            dns.says(SWITCH, Duration::ZERO, Ok("10.0.0.1"));
            tokio::time::advance(ASKED_AGAIN_AFTER - seconds(1)).await;
            assert_eq!(ask(&names, SWITCH).await.0.is_some(), is_answered);
            assert_eq!(dns.asked().len(), 1);
            tokio::time::advance(seconds(1)).await;
            assert_eq!(ask(&names, SWITCH).await.0, at("10.0.0.1"), "{no_address}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_name_that_nobody_ever_answers_for_is_not_awaited_for_ever() {
        let (dns, names) = names();
        dns.says(SWITCH, seconds(60), Ok("10.0.0.1"));
        let began = Instant::now();
        loop {
            let until = Instant::now() + names.patience();
            if names.resolve([SWITCH], until).await.awaited.is_empty() {
                break;
            }
            tokio::time::sleep(seconds(20)).await;
        }
        let awaited_for = began.elapsed();
        assert!(awaited_for >= FIRST_ANSWER_MAY_TAKE, "{awaited_for:?}");
        assert!(awaited_for < FIRST_ANSWER_MAY_TAKE + seconds(60));
    }

    #[tokio::test(start_paused = true)]
    async fn all_names_are_looked_up_two_at_a_time_in_their_order() {
        let (dns, names) = names();
        let all: Vec<String> = (1..=7).map(|n| format!("switch-{n}.example.com")).collect();
        for name in &all {
            dns.says(name, seconds(2), Ok("10.0.0.1"));
        }
        let given = all.iter().map(String::as_str).chain(["", "10.0.0.9"]);
        let resolved = names.resolve(given, Instant::now() + WAITS_FOR_NAMES).await;
        assert_eq!(resolved.addresses.len(), 4);
        assert_eq!(resolved.awaited.len(), 3);
        // Nobody asks for the others again, and they are looked up all the same.
        tokio::time::sleep(seconds(4)).await;
        assert_eq!(dns.asked(), all);
        assert_eq!(dns.script.lock().most_at_once, 2);
        let resolved = names
            .resolve(all.iter().map(String::as_str), Instant::now())
            .await;
        assert_eq!(resolved.addresses.len(), 7);
    }

    /// A server that stops, or a test that ends, takes its look-ups with it.
    #[test]
    fn a_look_up_that_ended_with_its_runtime_is_begun_anew() -> io::Result<()> {
        let (dns, names) = names();
        dns.says(SWITCH, seconds(3600), Ok("10.0.0.1"));
        for attempt in 0..2 {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()?;
            let resolved = runtime.block_on(names.resolve([SWITCH], Instant::now()));
            assert_eq!(resolved.awaited.len(), 1, "attempt {attempt}");
            runtime.block_on(tokio::task::yield_now());
        }
        assert_eq!(dns.asked().len(), 2);
        Ok(())
    }

    #[test]
    fn the_words_of_the_system_tell_a_name_that_is_none_from_silence() {
        for (words, is_none) in [
            ("failed to lookup address information: Name or service not known", true),
            (
                "failed to lookup address information: No address associated with hostname",
                true,
            ),
            (
                "failed to lookup address information: nodename nor servname provided, or not known",
                true,
            ),
            ("failed to lookup address information: Name does not resolve", true),
            (SILENCE, false),
            (
                "failed to lookup address information: Non-recoverable failure in name resolution",
                false,
            ),
        ] {
            assert_eq!(is_no_such_name(&io::Error::other(words)), is_none, "{words}");
        }
    }
}
