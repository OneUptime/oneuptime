//! Looking a server's name up.
//!
//! The agent and the CLI are static programs on Linux, with musl's resolver in them. They are to
//! find what every other program on the machine finds, and most of those have glibc's, which goes
//! through all the search domains of `/etc/resolv.conf`. musl's does not:
//!
//! - It gives up at a domain whose server answers with a fault or refuses. In a pod, where
//!   `ndots` is 5, it then never gets to ask for `oneuptime.example.com` itself.
//! - It ignores a list that is longer than 255 characters.
//! - It never looks in the search domains for a name with as many dots as `ndots`.

use futures::stream::{FuturesOrdered, StreamExt};
use std::future::Future;
use std::io;
use std::net::SocketAddr;

/// The addresses of `host`, each with `port`, as the system's resolver finds them. Where that is
/// musl's and finds none, the names that glibc's would have gone on to are looked up as well.
pub async fn look_up(host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
    let ask = |name: String| async move {
        let found = tokio::net::lookup_host((name, port)).await?;
        Ok(found.collect())
    };
    match ask(host.to_string()).await {
        Err(problem) if cfg!(target_env = "musl") => {
            let settings = tokio::fs::read_to_string("/etc/resolv.conf").await;
            let names = in_full(host, &settings.unwrap_or_default());
            first_found(names, ask).await.ok_or(problem)
        }
        found => found,
    }
}

/// Whether a lookup that failed with these `words` got no answer for now (`EAI_AGAIN`), instead
/// of the answer that there is no such name. The system tells the two apart in words only: these
/// are those of glibc and macOS, and musl's.
pub fn got_no_answer(words: &str) -> bool {
    [
        "Temporary failure in name resolution",
        "failed to lookup address information: Try again",
    ]
    .iter()
    .any(|known| words.contains(known))
}

/// Every name `host` may stand for by the `resolv.conf` in `settings`. Each ends in a dot, and so
/// is looked up as it is. A host with a dot in it is most likely a whole name already.
fn in_full(host: &str, settings: &str) -> Vec<String> {
    if host.is_empty() || host.ends_with('.') {
        return Vec::new();
    }
    let domains = settings.lines().rev().find_map(|line| {
        let (key, domains) = line.trim().split_once(char::is_whitespace)?;
        matches!(key, "search" | "domain").then_some(domains)
    });
    let mut names: Vec<String> = domains
        .unwrap_or_default()
        .split_whitespace()
        .map(|domain| format!("{host}.{}.", domain.trim_matches('.')))
        .collect();
    let itself = if host.contains('.') { 0 } else { names.len() };
    names.insert(itself, format!("{host}."));
    names
}

/// The addresses of the first of `names` that has any. All are asked for at once, so that a name
/// server which is silent is waited for only once more.
async fn first_found<F>(names: Vec<String>, ask: impl Fn(String) -> F) -> Option<Vec<SocketAddr>>
where
    F: Future<Output = io::Result<Vec<SocketAddr>>>,
{
    let mut answers: FuturesOrdered<F> = names.into_iter().map(ask).collect();
    while let Some(answer) = answers.next().await {
        if let Some(found) = answer.ok().filter(|found| !found.is_empty()) {
            return Some(found);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::time::{sleep, Instant};

    const POD: &str = "nameserver 10.96.0.10\n\
        search shop.svc.cluster.local svc.cluster.local cluster.local corp.example\n\
        options ndots:5\n";

    /// musl waits this long for a name server that is silent or keeps answering with a fault.
    const PATIENCE: Duration = Duration::from_secs(5);

    #[test]
    fn a_name_is_asked_for_as_it_is_and_in_every_search_domain() {
        let itself_first = [
            "oneuptime.example.com.",
            "oneuptime.example.com.shop.svc.cluster.local.",
            "oneuptime.example.com.svc.cluster.local.",
            "oneuptime.example.com.cluster.local.",
            "oneuptime.example.com.corp.example.",
        ];
        assert_eq!(in_full("oneuptime.example.com", POD), itself_first);
        // One word is hardly ever a whole name.
        let itself_last = [
            "oneuptime.shop.svc.cluster.local.",
            "oneuptime.svc.cluster.local.",
            "oneuptime.cluster.local.",
            "oneuptime.corp.example.",
            "oneuptime.",
        ];
        assert_eq!(in_full("oneuptime", POD), itself_last);
        // These say themselves that they are whole.
        for whole in ["oneuptime.example.com.", ""] {
            assert!(in_full(whole, POD).is_empty(), "{whole}");
        }
    }

    #[test]
    fn the_search_domains_are_those_of_the_last_line_that_names_any() {
        for (settings, domains) in [
            ("search a.example\nsearch b.example. c.example\n", 2),
            ("search a.example b.example\n  domain\tc.example\n", 1),
            ("# search a.example\n; domain b.example\nnameserver ::1", 0),
            ("search\n", 0),
            ("", 0),
        ] {
            let names = in_full("db.internal", settings);
            assert_eq!(names.len(), 1 + domains, "{settings}");
            assert!(names.iter().all(|name| !name.ends_with("..")), "{names:?}");
        }
        // However long the line is.
        let many: String = (0..32).map(|n| format!(" site-{n}.corp.example")).collect();
        assert_eq!(in_full("oneuptime", &format!("search{many}")).len(), 33);
    }

    /// The name server of the pod: `corp.example` is broken there, `silent.example` says nothing.
    async fn pods_names(name: String) -> io::Result<Vec<SocketAddr>> {
        let found = match name.as_str() {
            "oneuptime.example.com." => "192.0.2.1:443",
            "oneuptime.svc.cluster.local." => {
                sleep(Duration::from_secs(1)).await;
                "192.0.2.2:443"
            }
            "oneuptime.cluster.local." => "192.0.2.3:443",
            "alias.cluster.local." => return Ok(Vec::new()),
            _ => {
                if name.ends_with("corp.example.") || name.ends_with("silent.example.") {
                    sleep(PATIENCE).await;
                }
                return Err(io::Error::other("not found"));
            }
        };
        Ok(found.parse().into_iter().collect())
    }

    #[tokio::test(start_paused = true)]
    async fn a_broken_search_domain_hides_no_name() {
        for (host, address, waited) in [
            ("oneuptime.example.com", Some("192.0.2.1:443"), 0),
            // The first in the list counts, although the next one answers sooner.
            ("oneuptime", Some("192.0.2.2:443"), 1),
            ("nowhere.example.com", None, 5),
            ("alias", None, 5),
        ] {
            let began = Instant::now();
            let found = first_found(in_full(host, POD), pods_names).await;
            let found = found.map(|all| all.iter().map(ToString::to_string).collect::<Vec<_>>());
            assert_eq!(found, address.map(|one| vec![one.to_string()]), "{host}");
            assert_eq!(began.elapsed().as_secs(), waited, "{host}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn silence_is_waited_for_once_however_many_domains_there_are() {
        let settings = "search a.silent.example b.silent.example c.silent.example";
        let began = Instant::now();
        assert!(first_found(in_full("db", settings), pods_names)
            .await
            .is_none());
        assert_eq!(began.elapsed(), PATIENCE);
    }

    #[tokio::test]
    async fn the_system_is_asked_first() -> io::Result<()> {
        let found = look_up("localhost", 443).await?;
        assert!(!found.is_empty());
        assert!(found
            .iter()
            .all(|at| at.ip().is_loopback() && at.port() == 443));
        Ok(())
    }

    #[test]
    fn the_words_of_the_system_tell_no_answer_from_no_such_name() {
        for (words, no_answer) in [
            ("Temporary failure in name resolution", true),
            ("Try again", true),
            ("Name or service not known", false),
            ("No address associated with hostname", false),
            ("Name does not resolve", false),
        ] {
            let words = format!("dns error: failed to lookup address information: {words}");
            assert_eq!(got_no_answer(&words), no_answer, "{words}");
        }
        assert!(!got_no_answer("OneUptime is busy. Try again in a moment."));
    }
}
