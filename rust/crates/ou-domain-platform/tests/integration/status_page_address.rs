//! A status page's address, as `StatusPageService.getStatusPageURL` works it
//! out, and a URL as Express writes it into a `Location` header.

use ou_domain_platform::state::{PlatformConfig, StatusPageDomainRecord};
use ou_domain_platform::status_pages_forms::{encode_url, status_page_url};

fn domain(full_domain: &str, ssl: bool, custom: bool, cname: bool) -> StatusPageDomainRecord {
    StatusPageDomainRecord {
        full_domain: full_domain.to_string(),
        cname_verification_token: String::new(),
        is_cname_verified: cname,
        is_ssl_provisioned: ssl,
        is_custom_certificate: custom,
    }
}

/// `UsableCustomDomain.pick`: a domain whose certificate is in, else one
/// with its own certificate whose name points here, else - only where the
/// server orders no certificates itself - one whose name points here.
#[test]
fn the_domain_a_page_is_linked_by_is_picked_as_node_picks_it() {
    let pointing = domain("cname.example.test", false, false, true);
    let own_certificate = domain("own.example.test", false, true, true);
    let unverified_own = domain("unverified.example.test", false, true, false);
    let provisioned = domain("ssl.example.test", true, false, false);
    let nameless = domain("", true, false, true);
    let link = |domains: &[StatusPageDomainRecord], issues_certificates: bool| {
        let config = PlatformConfig {
            host: "oneuptime.example.test".to_string(),
            issues_free_custom_domain_certificates: issues_certificates,
            ..PlatformConfig::default()
        };
        status_page_url(&config, "page", domains)
    };
    let on_oneuptime = "https://oneuptime.example.test/status-page/page";

    let all = [
        nameless.clone(),
        pointing.clone(),
        unverified_own.clone(),
        own_certificate.clone(),
        provisioned,
    ];
    assert_eq!(link(&all, true), "https://ssl.example.test");
    let without_ssl = [pointing.clone(), unverified_own.clone(), own_certificate];
    assert_eq!(link(&without_ssl, true), "https://own.example.test");
    let only_pointing = [unverified_own, pointing];
    assert_eq!(link(&only_pointing, false), "https://cname.example.test");
    assert_eq!(link(&only_pointing, true), on_oneuptime);
    assert_eq!(link(&[nameless], false), on_oneuptime);
}

/// HTTPS for a domain with a certificate, else as the installation is
/// served; the installation's own `/status-page/{id}` without a domain.
#[test]
fn a_page_is_reached_at_its_domain_or_the_installation() {
    let mut config = PlatformConfig {
        http_protocol: "http".to_string(),
        host: "oneuptime.example.test".to_string(),
        ..PlatformConfig::default()
    };
    let pointing = [domain("cname.example.test", false, false, true)];
    assert_eq!(
        status_page_url(&config, "page", &pointing),
        "http://cname.example.test"
    );
    let own = [domain("own.example.test", false, true, true)];
    assert_eq!(
        status_page_url(&config, "page", &own),
        "https://own.example.test"
    );
    assert_eq!(
        status_page_url(&config, "page", &[]),
        "http://oneuptime.example.test/status-page/page"
    );
    config.http_protocol = "HTTPS".to_string();
    assert_eq!(
        status_page_url(&config, "page", &pointing),
        "https://cname.example.test"
    );
    config.issues_free_custom_domain_certificates = true;
    assert_eq!(
        status_page_url(&config, "page", &pointing),
        "https://oneuptime.example.test/status-page/page"
    );
}

/// The `encodeurl` package: characters outside the URL's own set and a
/// `%` that starts no escape are percent-encoded; escapes are kept.
#[test]
fn a_location_is_encoded_as_express_encodes_it() {
    for (url, encoded) in [
        (
            "https://a.test/x?y=1&z=[2]#f",
            "https://a.test/x?y=1&z=[2]#f",
        ),
        (
            "https://a.test/a b\"<>`{}",
            "https://a.test/a%20b%22%3C%3E%60%7B%7D",
        ),
        ("https://a.test/%20%zz%4", "https://a.test/%20%25zz%254"),
        ("https://a.test/\u{e9}\u{7f}", "https://a.test/%C3%A9%7F"),
        (
            "https://a.test/!$'()*+,;=:@|~",
            "https://a.test/!$'()*+,;=:@|~",
        ),
    ] {
        assert_eq!(encode_url(url), encoded, "{url}");
    }
}
