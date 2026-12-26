//! The names that the hosts of a monitor answer under, by which the cloud resources behind them are
//! found (Node's `CloudEndpointSuggestions`). A monitor rarely has the name that a cloud gave to a
//! load balancer: it checks `shop.example.com`, which points to it.
//!
//! What DNS answers is compared with the endpoints of the project's resources, and told to nobody.

use crate::cloud_reads::inventory::normalize_host;
use crate::custom_domain_certificates::reach::DnsLookup;
use crate::state::CloudEndpointName;
use futures::future::join_all;
use ou_http_kit::egress::{check_address, ip_literal};
use ou_http_kit::ssrf::{is_forbidden_hostname, is_private_hostname};
use serde_json::Value;
use std::time::Duration;

/// How many names a host is followed by its CNAME records (`CLOUD_ENDPOINT_CNAME_DEPTH`).
const NAMES_FOLLOWED: usize = 5;

/// How long the page that asks waits for DNS, whatever hosts the monitor has.
const LOOKUPS_TAKE_AT_MOST: Duration = Duration::from_secs(3);

/// Every name that each of `hosts` answers under, in order: the host itself, the names that its
/// CNAME records lead to, and the addresses of the last one. What DNS does not say in time is left
/// out, and without `dns` nothing is asked. A server that `keeps_off_private_networks` asks for no
/// private name, and leaves out the private addresses that a name resolves to.
pub(crate) async fn names_of_hosts(
    dns: Option<&dyn DnsLookup>,
    hosts: &[String],
    keeps_off_private_networks: bool,
) -> Vec<CloudEndpointName> {
    let names = hosts
        .iter()
        .map(|host| names_of(dns, host, keeps_off_private_networks));
    join_all(names).await.into_iter().flatten().collect()
}

async fn names_of(
    dns: Option<&dyn DnsLookup>,
    host: &str,
    keeps_off_private_networks: bool,
) -> Vec<CloudEndpointName> {
    let host = normalize_host(Some(&Value::from(host)));
    if host.is_empty() {
        return Vec::new();
    }
    let mut names = vec![host.clone()];
    if let Some(dns) = dns {
        let followed = follow(dns, &mut names, keeps_off_private_networks);
        if tokio::time::timeout(LOOKUPS_TAKE_AT_MOST, followed)
            .await
            .is_err()
        {
            tracing::debug!(%host, "DNS did not say in time where a monitor's host leads");
        }
    }
    names
        .into_iter()
        .map(|name| CloudEndpointName {
            name,
            via: host.clone(),
        })
        .collect()
}

/// Adds what the host in `names` leads to, each name as soon as it is known.
async fn follow(dns: &dyn DnsLookup, names: &mut Vec<String>, keeps_off_private_networks: bool) {
    let may_be_asked = |name: &str| {
        ip_literal(name).is_none()
            && !is_forbidden_hostname(name)
            && !(keeps_off_private_networks && is_private_hostname(name))
    };
    let Some(mut name) = names.first().cloned() else {
        return;
    };
    for _ in 0..NAMES_FOLLOWED {
        if !may_be_asked(&name) {
            return;
        }
        let answer = dns.resolve_cname(&name).await;
        let next = answer.values.into_iter().next().map(Value::from);
        let next = normalize_host(next.as_ref());
        if next.is_empty() || names.contains(&next) {
            break;
        }
        names.push(next.clone());
        name = next;
    }
    if !may_be_asked(&name) {
        return;
    }
    for address in dns.resolve_addresses(&name).await.values {
        let may_be_compared = ip_literal(&address)
            .is_some_and(|ip| check_address(ip, keeps_off_private_networks).is_none());
        if may_be_compared && !names.contains(&address) {
            names.push(address);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::custom_domains::DnsLookupAnswer;
    use async_trait::async_trait;
    use parking_lot::Mutex;
    use tokio::time::Instant;

    const ALIAS: &str = "dualstack.shop-1.us-east-1.elb.amazonaws.com";

    /// Answers what it is given, `NEVER` not at all, and remembers what it was asked.
    #[derive(Debug, Default)]
    struct MadeUpDns {
        /// A name, and the name that its CNAME record gives.
        points_to: Vec<(&'static str, &'static str)>,
        /// A name, and its addresses.
        addresses: Vec<(&'static str, Vec<&'static str>)>,
        asked: Mutex<Vec<String>>,
    }

    const NEVER: &str = "never.example.com";

    impl MadeUpDns {
        async fn asked_for(&self, record: &str, name: &str) {
            self.asked.lock().push(format!("{record} {name}"));
            if name == NEVER {
                std::future::pending::<()>().await;
            }
        }
    }

    fn answer(values: Vec<String>) -> DnsLookupAnswer {
        DnsLookupAnswer {
            values,
            failure: None,
            error_code: None,
        }
    }

    #[async_trait]
    impl DnsLookup for MadeUpDns {
        async fn resolve_cname(&self, name: &str) -> DnsLookupAnswer {
            self.asked_for("CNAME", name).await;
            let of_it = self.points_to.iter().filter(|(from, _)| *from == name);
            answer(of_it.map(|(_, to)| format!("{to}.")).collect())
        }

        async fn resolve_addresses(&self, name: &str) -> DnsLookupAnswer {
            self.asked_for("addresses", name).await;
            let of_it = self.addresses.iter().filter(|(of, _)| *of == name);
            answer(
                of_it
                    .flat_map(|(_, them)| them)
                    .map(ToString::to_string)
                    .collect(),
            )
        }
    }

    /// The names of `hosts`, each with the host it was reached from.
    async fn names(
        dns: &MadeUpDns,
        hosts: &[&str],
        keeps_off_private_networks: bool,
    ) -> Vec<(String, String)> {
        let hosts: Vec<String> = hosts.iter().map(ToString::to_string).collect();
        let found = names_of_hosts(Some(dns), &hosts, keeps_off_private_networks).await;
        found.into_iter().map(|one| (one.name, one.via)).collect()
    }

    fn all_from(host: &str, names: &[&str]) -> Vec<(String, String)> {
        let pair = |name: &&str| ((*name).to_string(), host.to_string());
        names.iter().map(pair).collect()
    }

    #[tokio::test]
    async fn the_host_then_the_names_it_points_to_then_the_addresses_of_the_last() {
        let dns = MadeUpDns {
            points_to: vec![
                ("shop.example.com", "cdn.example.com"),
                ("cdn.example.com", ALIAS),
            ],
            addresses: vec![(ALIAS, vec!["198.51.100.7", "2001:db8::7", "198.51.100.7"])],
            ..MadeUpDns::default()
        };
        assert_eq!(
            names(&dns, &["Shop.example.com.", "192.0.2.4"], false).await,
            [
                all_from(
                    "shop.example.com",
                    &[
                        "shop.example.com",
                        "cdn.example.com",
                        ALIAS,
                        "198.51.100.7",
                        "2001:db8::7"
                    ]
                ),
                all_from("192.0.2.4", &["192.0.2.4"]),
            ]
            .concat()
        );
    }

    #[tokio::test]
    async fn five_names_are_followed_at_most_and_a_loop_once() {
        let dns = MadeUpDns {
            points_to: vec![
                ("a.example.com", "b.example.com"),
                ("b.example.com", "c.example.com"),
                ("c.example.com", "d.example.com"),
                ("d.example.com", "e.example.com"),
                ("e.example.com", "f.example.com"),
                ("f.example.com", "g.example.com"),
                ("x.example.com", "y.example.com"),
                ("y.example.com", "x.example.com"),
            ],
            addresses: vec![
                ("f.example.com", vec!["198.51.100.6"]),
                ("y.example.com", vec!["198.51.100.9"]),
            ],
            ..MadeUpDns::default()
        };
        let letters = ["a", "b", "c", "d", "e", "f"].map(|name| format!("{name}.example.com"));
        let mut followed: Vec<&str> = letters.iter().map(String::as_str).collect();
        followed.push("198.51.100.6");
        assert_eq!(
            names(&dns, &["a.example.com"], false).await,
            all_from("a.example.com", &followed)
        );
        assert_eq!(
            names(&dns, &["x.example.com"], false).await,
            all_from(
                "x.example.com",
                &["x.example.com", "y.example.com", "198.51.100.9"]
            )
        );
    }

    #[tokio::test]
    async fn nothing_is_looked_up_for_an_address_or_without_a_dns() {
        let dns = MadeUpDns::default();
        assert_eq!(
            names(&dns, &["192.0.2.4", "[2001:db8::5]", ""], false).await,
            [
                all_from("192.0.2.4", &["192.0.2.4"]),
                all_from("2001:db8::5", &["2001:db8::5"]),
            ]
            .concat()
        );
        assert_eq!(*dns.asked.lock(), Vec::<String>::new());

        let hosts = ["shop.example.com".to_string()];
        let found = names_of_hosts(None, &hosts, false).await;
        let found: Vec<&str> = found.iter().map(|one| one.name.as_str()).collect();
        assert_eq!(found, ["shop.example.com"]);
    }

    /// However many of them get no answer, and at whichever step.
    #[tokio::test(start_paused = true)]
    async fn the_page_waits_seconds_for_dns_and_what_was_found_until_then_counts() {
        let dns = MadeUpDns {
            points_to: vec![("shop.example.com", NEVER)],
            addresses: vec![("www.example.com", vec!["198.51.100.8"])],
            ..MadeUpDns::default()
        };
        let begun = Instant::now();
        assert_eq!(
            names(&dns, &["shop.example.com", NEVER, "www.example.com"], false).await,
            [
                all_from("shop.example.com", &["shop.example.com", NEVER]),
                all_from(NEVER, &[NEVER]),
                all_from("www.example.com", &["www.example.com", "198.51.100.8"]),
            ]
            .concat()
        );
        assert_eq!(begun.elapsed().as_secs(), LOOKUPS_TAKE_AT_MOST.as_secs());
    }

    /// The name itself is compared all the same: a resource may be stored under it.
    #[tokio::test]
    async fn private_names_and_addresses_are_left_alone_where_private_networks_are_kept_off() {
        let dns = || MadeUpDns {
            points_to: vec![("db.example.com", "db.shop.svc")],
            addresses: vec![
                ("www.example.com", vec!["127.0.0.1", "10.0.0.5", "8.8.8.8"]),
                ("db.shop.svc", vec!["10.0.0.6"]),
                ("db", vec!["10.0.0.7"]),
            ],
            ..MadeUpDns::default()
        };
        let hosts = ["www.example.com", "db.example.com", "db", "localhost"];
        let with = |www: &[&str], db: &[&str], short: &[&str]| {
            [
                all_from("www.example.com", www),
                all_from("db.example.com", db),
                all_from("db", short),
                all_from("localhost", &["localhost"]),
            ]
            .concat()
        };

        let kept_off = dns();
        assert_eq!(
            names(&kept_off, &hosts, true).await,
            with(
                &["www.example.com", "8.8.8.8"],
                &["db.example.com", "db.shop.svc"],
                &["db"]
            )
        );
        let mut asked = kept_off.asked.lock().clone();
        asked.sort();
        assert_eq!(
            asked,
            [
                "CNAME db.example.com",
                "CNAME www.example.com",
                "addresses www.example.com"
            ]
        );
        assert_eq!(
            names(&dns(), &hosts, false).await,
            with(
                &["www.example.com", "10.0.0.5", "8.8.8.8"],
                &["db.example.com", "db.shop.svc", "10.0.0.6"],
                &["db", "10.0.0.7"]
            )
        );
    }
}
