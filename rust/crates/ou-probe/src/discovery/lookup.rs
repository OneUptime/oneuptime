//! `oneuptime lookup`, for whoever compares what the probe's DNS servers say with what their own
//! do: the probe's image has no nslookup (#22068).

use super::resolvers::{query_ptr_on_server, PtrAttempt};
use super::*;

/// How many DNS servers are asked for a name, as many as a scan asks.
const SERVERS_ASKED: usize = 3;

/// How long each of them has to answer.
const SERVER_TIMEOUT: Duration = Duration::from_secs(5);

/// The addresses of a name, as the probe's checks find them, or the name that each DNS server of
/// this machine has for an address, a line for each. The error says why there is none.
pub async fn look_up(name_or_address: &str) -> Result<String, String> {
    let Ok(address) = name_or_address.parse::<IpAddr>() else {
        return addresses_of(name_or_address).await;
    };
    let hosts_file = Path::new("/etc/hosts");
    let resolv_conf = Path::new("/etc/resolv.conf");
    names_of_one(address, hosts_file, resolv_conf, SERVER_TIMEOUT).await
}

async fn addresses_of(name: &str) -> Result<String, String> {
    match tokio::net::lookup_host((name, 0)).await {
        Ok(found) => {
            let addresses: Vec<String> = found.map(|found| found.ip().to_string()).collect();
            Ok(addresses.join("\n"))
        }
        Err(error) => Err(format!("{name} has no address: {error}")),
    }
}

async fn names_of_one(
    address: IpAddr,
    hosts_file: &Path,
    resolv_conf: &Path,
    within: Duration,
) -> Result<String, String> {
    let listed = hosts_file_names(hosts_file).remove(&address.to_canonical());
    let mut has_name = listed.is_some();
    let mut lines: Vec<String> = listed
        .map(|name| format!("{}: {name}", hosts_file.display()))
        .into_iter()
        .collect();

    let servers = system_dns_servers(resolv_conf).await;
    for server in servers.into_iter().take(SERVERS_ASKED) {
        let says = match query_ptr_on_server(&reverse_name(address), server, within).await {
            PtrAttempt::Named(name) => {
                has_name = true;
                name
            }
            PtrAttempt::NoRecord => "no name (no PTR record)".to_string(),
            PtrAttempt::UnusableName => "a name that is not a valid hostname".to_string(),
            PtrAttempt::Failure { reason, .. } => format!("no answer ({reason})"),
        };
        lines.push(format!("{}: {says}", server.ip()));
    }
    let lines = lines.join("\n");
    if has_name {
        Ok(lines)
    } else {
        Err(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{dns_name, dns_question, dns_reply, FakeDns};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What the lookup of `address` says with these DNS servers and this hosts file.
    async fn asked(
        address: &str,
        servers: &[&FakeDns],
        hosts: &str,
    ) -> Result<Result<String, String>, Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let hosts_file = folder.path().join("hosts");
        std::fs::write(&hosts_file, hosts)?;
        let resolv_conf = folder.path().join("resolv.conf");
        let servers: String = servers
            .iter()
            .map(|server| format!("nameserver {}\n", server.address))
            .collect();
        std::fs::write(&resolv_conf, servers)?;

        let within = Duration::from_millis(300);
        let said = names_of_one(address.parse()?, &hosts_file, &resolv_conf, within).await;
        let folder = folder.path().display().to_string();
        let named = |lines: String| lines.replace(&format!("{folder}/"), "");
        Ok(said.map(named).map_err(named))
    }

    #[tokio::test]
    async fn an_address_has_the_name_that_each_server_gives_it() -> TestResult {
        let own = FakeDns::start(|query| {
            assert_eq!(dns_question(query), "5.0.0.10.in-addr.arpa");
            let name = dns_name("fileserver.example.com");
            let answer = (None, DNS_PTR_TYPE, 300, name);
            Some(dns_reply(query, 0, &[answer]))
        })
        .await?;
        let public = FakeDns::start(|query| Some(dns_reply(query, 3, &[]))).await?;
        let broken = FakeDns::start(|query| Some(dns_reply(query, 2, &[]))).await?;

        // Unlike a scan, it goes on after the first answer: the servers are what is compared.
        let said = asked("10.0.0.5", &[&public, &own, &broken, &own], "").await?;
        let lines = "127.0.0.1: no name (no PTR record)\n\
                     127.0.0.1: fileserver.example.com\n\
                     127.0.0.1: no answer (SERVFAIL)";
        assert_eq!(said, Ok(lines.to_string()));
        assert_eq!(own.queries().len(), 1, "a scan asks three servers");

        let hosts = "10.0.0.5 files.example.com\n";
        let said = asked("10.0.0.5", &[&public], hosts).await?;
        let lines = "hosts: files.example.com\n127.0.0.1: no name (no PTR record)";
        assert_eq!(said, Ok(lines.to_string()));
        Ok(())
    }

    #[tokio::test]
    async fn an_address_without_a_name_fails_and_says_why() -> TestResult {
        let public = FakeDns::start(|query| Some(dns_reply(query, 3, &[]))).await?;
        let said = asked("2001:db8::5", &[&public], "10.0.0.5 files\n").await?;
        assert_eq!(said, Err("127.0.0.1: no name (no PTR record)".to_string()));

        let silent = FakeDns::start(|_| None).await?;
        let said = asked("10.0.0.5", &[&silent], "").await?;
        let why = said.err().ok_or("a silent server named an address")?;
        assert!(why.starts_with("127.0.0.1: no answer ("), "{why}");
        assert!(why.contains("timed out"), "{why}");
        Ok(())
    }

    #[tokio::test]
    async fn a_name_has_the_addresses_that_the_system_finds() -> TestResult {
        let found = look_up("localhost").await?;
        assert!(found.lines().count() > 0);
        for address in found.lines() {
            assert!(address.parse::<IpAddr>()?.is_loopback(), "{found}");
        }

        // No label has more than 63 characters, so no server is asked.
        let name = "a".repeat(64);
        let said = look_up(&name).await.err().unwrap_or_default();
        assert!(
            said.starts_with(&format!("{name} has no address: ")),
            "{said}"
        );
        Ok(())
    }
}
