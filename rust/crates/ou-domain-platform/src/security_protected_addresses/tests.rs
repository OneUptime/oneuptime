use super::checker::*;
use super::*;

fn block(text: &str) -> NetworkAddressBlock {
    parse(text).unwrap_or_else(|| NetworkAddressBlock {
        family: AddressFamily::V4,
        groups: vec![0, 0],
        prefix_length: 0,
        text: String::new(),
    })
}

#[test]
fn an_address_is_read_however_a_record_wrote_it() {
    assert_eq!(
        read_security_address("203.0.113.7").as_deref(),
        Some("203.0.113.7")
    );
    assert_eq!(
        read_security_address(" 203.0.113.7:8443 ").as_deref(),
        Some("203.0.113.7")
    );
    assert_eq!(
        read_security_address("[2001:db8::1]:443").as_deref(),
        Some("2001:db8::1")
    );
    assert_eq!(
        read_security_address("fe80::1%eth0").as_deref(),
        Some("fe80::1")
    );
    assert_eq!(read_security_address("203.0.113.7:99999"), None);
    assert_eq!(read_security_address("web-3.example.com"), None);
}

#[test]
fn a_block_is_described_as_node_describes_it() {
    let host = protections_of(
        ["203.0.113.7"],
        ProtectedAddressSource::Host,
        "web-3",
        Some("1"),
        None,
        None,
    );
    assert_eq!(
        describe_protection("203.0.113.0/24", &host[0]),
        "203.0.113.0/24 holds 203.0.113.7. 203.0.113.7 is the address of host web-3."
    );
    assert_eq!(
        describe_protection("203.0.113.7", &host[0]),
        "203.0.113.7 is the address of host web-3."
    );
    let listed = protections_of(
        ["198.51.100.0/24"],
        ProtectedAddressSource::ProtectedEntity,
        "Office",
        None,
        None,
        None,
    );
    assert_eq!(
        describe_protection("198.51.100.9", &listed[0]),
        "198.51.100.9 is inside 198.51.100.0/24. 198.51.100.0/24 is on your Protected Entities list."
    );
    let local = find_local_range_protection(&block("10.1.2.3"));
    assert!(local.is_some());
    let withheld = host[0].withheld();
    assert_eq!(
        describe_protection("203.0.113.7", &withheld),
        "203.0.113.7 is one of your project's own addresses."
    );
    let balancer = protections_of(
        ["198.51.100.20"],
        ProtectedAddressSource::CloudResource,
        "prod-alb",
        None,
        Some("Application Load Balancer"),
        None,
    );
    assert_eq!(
        describe_protection("198.51.100.20", &balancer[0]),
        "198.51.100.20 is the address of Application Load Balancer prod-alb."
    );
}

#[test]
fn the_ranges_not_on_the_internet_and_google_s_front_ends_are_always_protected() {
    for value in [
        "10.0.0.1",
        "192.168.1.0/24",
        "fd00::5",
        "127.0.0.1",
        "0.0.0.0/0",
    ] {
        assert!(
            find_local_range_protection(&block(value)).is_some(),
            "{value}"
        );
    }
    for value in ["203.0.113.7", "8.8.8.8", "2001:db8::1"] {
        assert!(
            find_local_range_protection(&block(value)).is_none(),
            "{value}"
        );
    }
    let google = google_front_end_protections();
    assert!(find_protection_among(&block("35.191.10.4"), &google).is_some());
    assert!(find_protection_among(&block("130.211.2.0/24"), &google).is_some());
    assert!(find_protection_among(&block("203.0.113.7"), &google).is_none());
    let cloud = oneuptime_cloud_protections("203.0.113.40, 198.51.100.0/28");
    assert_eq!(cloud.len(), 2);
    assert!(find_protection_among(&block("198.51.100.3"), &cloud).is_some());
}

#[test]
fn a_block_narrows_each_read_by_the_text_its_addresses_contain() {
    assert_eq!(
        protected_address_prefilter(&block("35.205.11.0/24")).as_deref(),
        Some("35.205.11.")
    );
    assert_eq!(
        protected_address_prefilter(&block("35.205.11.131")).as_deref(),
        Some("35.205.11.131")
    );
    assert_eq!(protected_address_prefilter(&block("35.0.0.0/7")), None);
    assert_eq!(
        protected_address_prefilter(&block("2001:db8::/32")).as_deref(),
        Some("2001:")
    );
    assert_eq!(
        protected_address_prefilter(&block("::1")).as_deref(),
        Some(":")
    );
}

#[test]
fn cloud_endpoints_and_properties_and_node_addresses_are_read_as_node_reads_them() {
    assert_eq!(
        read_cloud_endpoints(&serde_json::json!([
            "https://prod-alb-1.eu-west-1.elb.amazonaws.com/",
            "203.0.113.20:443",
            "[2001:db8::7]:8443",
            "203.0.113.20"
        ])),
        vec![
            "prod-alb-1.eu-west-1.elb.amazonaws.com".to_string(),
            "203.0.113.20".to_string(),
            "2001:db8::7".to_string()
        ]
    );
    assert_eq!(
        flatten_cloud_properties(&serde_json::json!({
            "networkInterfaces": [{ "accessConfigs": [{ "natIP": "34.1.2.3" }] }],
            "address": "198.51.100.30",
            "empty": "",
        })),
        vec![
            "198.51.100.30".to_string(),
            r#"{"accessConfigs":[{"natIP":"34.1.2.3"}]}"#.to_string()
        ]
    );
    assert_eq!(
        kubernetes_node_addresses(&serde_json::json!({ "addresses": [
            { "type": "InternalIP", "address": "10.0.0.4" },
            { "type": "Hostname", "address": "node-1" },
            { "type": "ExternalIP", "address": "203.0.113.50" }
        ] })),
        vec!["10.0.0.4".to_string(), "203.0.113.50".to_string()]
    );
}

#[tokio::test]
async fn dns_cache_returns_cached_answers_and_classifies_no_address_errors() {
    for msg in [
        "failed to lookup address information: Name or service not known",
        "No address associated with hostname",
        "nodename nor servname provided, or not known",
        "DNS lookup returned no data",
    ] {
        assert!(
            is_no_address(&std::io::Error::other(msg)),
            "expected no-address classification for: {msg}"
        );
    }
    assert!(!is_no_address(&std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        "DNS server timed out"
    )));

    let cache = DnsCache::default();
    cache.answers.lock().insert(
        "lb.example.test".to_string(),
        DnsAnswer {
            addresses: vec!["203.0.113.42".to_string()],
            is_resolved: true,
            until: Instant::now() + Duration::from_secs(60),
        },
    );
    assert_eq!(
        cache.lookup(" LB.Example.Test. ").await,
        (vec!["203.0.113.42".to_string()], true)
    );
    // Loopback literal resolves cleanly via OS lookup without external network.
    let (loopback, resolved) = cache.lookup("127.0.0.1").await;
    assert!(resolved);
    assert_eq!(loopback, vec!["127.0.0.1".to_string()]);
}
