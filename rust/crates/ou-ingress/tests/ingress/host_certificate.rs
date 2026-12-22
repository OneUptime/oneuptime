//! Your own certificate for HOST (#12971), as `HostCertificate.test.js`
//! checks it: the checks, against certificates made as the tests run; where
//! the ingress reads the files from on Docker Compose and on Kubernetes; the
//! copy into ServerCerts it serves HOST from; and the command line run.sh
//! and diagnose.sh run.

use chrono::{DateTime, Duration as Days, Utc};
use ou_ingress::host_certificate::{
    check_line, findings_of_pair, fix_of, hostname_of, install, is_inside, path_in_ingress,
    read_in_ingress, run, settings_of, where_of, Files, Finding, Installed, Level, Settings,
    EXPIRY_WARN_DAYS, MAXIMUM_FILE_BYTES,
};
use ou_ingress::Env;

use crate::support::{begin, end, env_of, mode_of, private_key_label, Made, Pair, TestResult};

const HOST: &str = "oneuptime.acme.com";

/// The findings of a pair, as the ingress reads them, for `hostname` at `now`.
fn findings_at(certificate: &str, key: &str, hostname: &str, now: DateTime<Utc>) -> Vec<Finding> {
    findings_of_pair(
        certificate,
        key,
        hostname,
        now,
        Files {
            certificate: "cert.pem",
            key: "key.pem",
        },
    )
}

fn findings_of(pair: &Pair) -> Vec<Finding> {
    findings_at(&pair.certificate, &pair.key, HOST, Utc::now())
}

/// Each finding, as `level:id`.
fn ids_of(findings: &[Finding]) -> Vec<String> {
    findings
        .iter()
        .map(|entry| format!("{}:{}", entry.level.as_str(), entry.id))
        .collect()
}

/// The ingress's environment for the pair in `certificate` and `key`.
fn env_for(certificate: &str, key: &str, host: &str) -> Env {
    env_of(&[
        ("SSL_CERTIFICATE_FILE", certificate),
        ("SSL_CERTIFICATE_KEY_FILE", key),
        ("HOST", host),
    ])
}

fn shown(path: &std::path::Path) -> String {
    path.display().to_string()
}

/// `host-certificate` with `args`: its exit status, and what it printed.
fn command(args: &[&str], env: &Env) -> (i32, String, String) {
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let status = run(&args, env, Utc::now(), &mut out, &mut err);
    (
        status,
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&err).into_owned(),
    )
}

#[test]
fn neither_setting_set_is_none_and_each_is_trimmed() {
    assert_eq!(settings_of(&Env::new()), None);
    assert_eq!(
        settings_of(&env_of(&[
            ("SSL_CERTIFICATE_FILE", "  "),
            ("SSL_CERTIFICATE_KEY_FILE", "")
        ])),
        None
    );
    assert_eq!(
        settings_of(&env_of(&[
            ("SSL_CERTIFICATE_FILE", " ./certs/a.crt "),
            ("SSL_CERTIFICATE_KEY_FILE", "./certs/a.key\n")
        ])),
        Some(Settings {
            certificate_file: "./certs/a.crt".to_string(),
            key_file: "./certs/a.key".to_string(),
        })
    );
}

#[test]
fn hosts_name_is_host_without_its_port_in_lower_case_as_run_sh_names_its_files() {
    assert_eq!(hostname_of("OneUptime.Acme.com:8443"), HOST);
    assert_eq!(hostname_of("203.0.113.10:8080"), "203.0.113.10");
    assert_eq!(hostname_of("[2001:DB8::1]:8443"), "[2001:db8::1]");
    assert_eq!(hostname_of("2001:db8::1"), "2001:db8::1");
    assert_eq!(hostname_of(""), "");
    assert_eq!(hostname_of(" OneUptime.Acme.com "), HOST);
    // Brackets that never close keep what follows them.
    assert_eq!(hostname_of("[2001:db8::1"), "[2001:db8::1");
}

#[test]
fn a_path_that_does_not_start_with_a_slash_is_read_from_the_folder_config_env_is_in() {
    assert_eq!(
        path_in_ingress("./certs/oneuptime.crt"),
        "/etc/oneuptime/certs/oneuptime.crt"
    );
    assert_eq!(
        path_in_ingress("certs/oneuptime.crt"),
        "/etc/oneuptime/certs/oneuptime.crt"
    );
    assert_eq!(
        path_in_ingress("/etc/oneuptime/host-certificate/tls.crt"),
        "/etc/oneuptime/host-certificate/tls.crt"
    );
    assert_eq!(
        path_in_ingress("/etc//oneuptime/./a/../b"),
        "/etc/oneuptime/b"
    );
    assert!(is_inside(
        "/etc/oneuptime/certs",
        "/etc/oneuptime/certs/a.crt"
    ));
    assert!(!is_inside("/etc/oneuptime/certs", "/etc/oneuptime/certs"));
    assert!(!is_inside(
        "/etc/oneuptime/certs",
        "/etc/oneuptime/config.env"
    ));
}

#[test]
fn a_fix_names_the_secret_on_kubernetes_and_the_files_on_docker_compose() {
    let secret = where_of(&env_of(&[
        (
            "SSL_CERTIFICATE_FILE",
            "/etc/oneuptime/host-certificate/tls.crt",
        ),
        (
            "SSL_CERTIFICATE_KEY_FILE",
            "/etc/oneuptime/host-certificate/tls.key",
        ),
    ]));
    let files = where_of(&env_of(&[
        ("SSL_CERTIFICATE_FILE", "./certs/oneuptime.crt"),
        ("SSL_CERTIFICATE_KEY_FILE", "./certs/oneuptime.key"),
    ]));
    assert!(fix_of("own-certificate-key-mismatch", &secret).contains(
        "in the Secret ssl.certificate.existingSecret names (kubectl create secret tls <name> --cert=cert.pem --key=key.pem --dry-run=client -o yaml | kubectl apply -f -)"
    ));
    assert!(fix_of("own-certificate-key-mismatch", &files)
        .contains("in the files SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE name:"));
    assert_eq!(where_of(&Env::new()), files);
}

#[test]
fn each_finding_that_stops_or_warns_has_its_fix_and_the_others_none() {
    for id in [
        "own-certificate-incomplete",
        "own-certificate-no-host",
        "own-certificate-outside-certs-folder",
        "own-certificate-file-missing",
        "own-certificate-not-a-file",
        "own-certificate-file-unreadable",
        "own-certificate-file-too-large",
        "own-certificate-no-certificate",
        "own-certificate-unreadable",
        "own-certificate-no-key",
        "own-certificate-key-unreadable",
        "own-certificate-key-passphrase",
        "own-certificate-key-mismatch",
        "own-certificate-not-first",
        "own-certificate-wrong-name",
        "own-certificate-expired",
        "own-certificate-not-yet-valid",
        "own-certificate-expiring",
    ] {
        assert!(!fix_of(id, "the files").is_empty(), "{id}");
    }
    assert_eq!(fix_of("own-certificate-valid", "the files"), "");
    assert_eq!(
        fix_of("own-certificate-incomplete", "the files"),
        "Set both SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE, or neither."
    );
    assert_eq!(
        fix_of("own-certificate-no-host", "the files"),
        "Set HOST to the name people open OneUptime at, which the certificate covers."
    );
    assert_eq!(
        fix_of("own-certificate-outside-certs-folder", "the files"),
        "Copy the file into the certs folder beside config.env, and name it as ./certs/<file name>."
    );
}

#[test]
fn a_line_of_check_has_four_fields_and_no_line_break_whatever_a_message_holds() {
    let finding = |id, level, message: &str| Finding {
        id,
        level,
        message: message.to_string(),
    };
    assert_eq!(
        check_line(
            &finding(
                "own-certificate-expired",
                Level::Stop,
                "The certificate | in a\nfile expired."
            ),
            "the files"
        ),
        "stop|own-certificate-expired|The certificate in a file expired.|Put the renewed certificate and its key in the files: the ingress serves them within a minute or two, with no restart."
    );
    assert_eq!(
        check_line(
            &finding("own-certificate-valid", Level::Ok, "Fine."),
            "the files"
        ),
        "ok|own-certificate-valid|Fine.|"
    );
    assert_eq!(
        check_line(
            &finding("own-certificate-expiring", Level::Warn, " |Soon.| "),
            "the files"
        ),
        "warn|own-certificate-expiring|Soon.|Put the renewed certificate and its key in the files: the ingress serves them within a minute or two, with no restart."
    );
}

#[test]
fn a_pair_that_passes_says_which_certificate_host_is_served_with_by_whom_for_which_names_until_when(
) -> TestResult {
    let made = Made::new()?;
    assert_eq!(
        findings_of(&made.good),
        [Finding {
            id: "own-certificate-valid",
            level: Level::Ok,
            message: format!(
                "HOST ({HOST}) is served with the certificate in cert.pem, issued by Acme Corp for {HOST}; it expires on {}.",
                made.expires_on
            ),
        }]
    );
    Ok(())
}

#[test]
fn a_certificate_followed_by_the_root_that_issued_it_passes() -> TestResult {
    let made = Made::new()?;
    assert_eq!(
        ids_of(&findings_of(&made.chained)),
        ["ok:own-certificate-valid"]
    );
    Ok(())
}

#[test]
fn the_chain_before_the_certificate_stops_it_nginx_serves_the_first() -> TestResult {
    let made = Made::new()?;
    assert_eq!(
        ids_of(&findings_of(&made.reversed)),
        [
            "stop:own-certificate-wrong-name",
            "stop:own-certificate-not-first"
        ]
    );
    Ok(())
}

#[test]
fn a_key_that_is_not_the_certificates_stops_it() -> TestResult {
    let made = Made::new()?;
    assert_eq!(
        findings_at(&made.good.certificate, &made.other.key, HOST, Utc::now()),
        [Finding {
            id: "own-certificate-key-mismatch",
            level: Level::Stop,
            message: "The private key in key.pem is not the key of the certificate in cert.pem, so nginx cannot serve them.".to_string(),
        }]
    );
    Ok(())
}

#[test]
fn a_certificate_for_another_name_stops_it_saying_which_names_it_has() -> TestResult {
    let made = Made::new()?;
    assert_eq!(
        findings_of(&made.elsewhere),
        [Finding {
            id: "own-certificate-wrong-name",
            level: Level::Stop,
            message: format!("The certificate in cert.pem is for status.example.org, which does not cover {HOST}, HOST's name, so browsers refuse it."),
        }]
    );
    Ok(())
}

#[test]
fn a_wildcard_covers_one_level_below_it_as_browsers_read_it() -> TestResult {
    let made = Made::new()?;
    let wildcard = |hostname| {
        ids_of(&findings_at(
            &made.wildcard.certificate,
            &made.wildcard.key,
            hostname,
            Utc::now(),
        ))
    };
    assert_eq!(wildcard(HOST), ["ok:own-certificate-valid"]);
    assert_eq!(wildcard("acme.com"), ["stop:own-certificate-wrong-name"]);
    assert_eq!(
        wildcard("a.oneuptime.acme.com"),
        ["stop:own-certificate-wrong-name"]
    );
    Ok(())
}

#[test]
fn a_partial_wildcard_covers_part_of_the_first_label_but_never_an_internationalized_one(
) -> TestResult {
    let made = Made::new()?;
    let partial = |hostname| {
        findings_at(
            &made.partial.certificate,
            &made.partial.key,
            hostname,
            Utc::now(),
        )
    };
    assert_eq!(
        ids_of(&partial("xyz.acme.com")),
        ["ok:own-certificate-valid"]
    );
    assert_eq!(ids_of(&partial("x.acme.com")), ["ok:own-certificate-valid"]);
    // Its email address is no name a browser reads.
    assert_eq!(
        partial("xn--bcher-kva.acme.com"),
        [Finding {
            id: "own-certificate-wrong-name",
            level: Level::Stop,
            message: "The certificate in cert.pem is for x*.acme.com, which does not cover xn--bcher-kva.acme.com, HOST's name, so browsers refuse it.".to_string(),
        }]
    );
    Ok(())
}

#[test]
fn an_ip_address_is_covered_by_an_ip_address_name_alone() -> TestResult {
    let made = Made::new()?;
    let now = Utc::now();
    assert_eq!(
        ids_of(&findings_at(
            &made.address.certificate,
            &made.address.key,
            "203.0.113.10",
            now
        )),
        ["ok:own-certificate-valid"]
    );
    assert_eq!(
        ids_of(&findings_at(
            &made.good.certificate,
            &made.good.key,
            "203.0.113.10",
            now
        )),
        ["stop:own-certificate-wrong-name"]
    );
    // An IPv6 address, in brackets as HOST writes it.
    assert_eq!(
        findings_at(&made.address.certificate, &made.address.key, "[2001:db8::1]", now)[0].message,
        "The certificate in cert.pem is for 203.0.113.10, which does not cover [2001:db8::1], HOST's name, so browsers refuse it."
    );
    Ok(())
}

#[test]
fn a_certificate_without_alternative_names_is_read_by_its_common_name() -> TestResult {
    let made = Made::new()?;
    let pair = &made.common_name_only;
    assert_eq!(
        findings_of(pair)[0].message,
        format!(
            "HOST ({HOST}) is served with the certificate in cert.pem, issued by Acme Corp for {HOST}; it expires on {}.",
            made.expires_on
        )
    );
    // No name at all, from no named issuer.
    let unnamed = &made.unnamed;
    assert_eq!(
        findings_of(unnamed)[0].message,
        format!("The certificate in cert.pem is for no name, which does not cover {HOST}, HOST's name, so browsers refuse it.")
    );
    assert_eq!(
        findings_at(&unnamed.certificate, &unnamed.key, "", Utc::now())[0].message,
        format!(
            "HOST () is served with the certificate in cert.pem, issued by an unnamed issuer for no name; it expires on {}.",
            made.expires_on
        )
    );
    Ok(())
}

#[test]
fn an_expired_certificate_stops_it_and_so_does_one_not_valid_yet() -> TestResult {
    let made = Made::new()?;
    let at = |now| {
        ids_of(&findings_at(
            &made.good.certificate,
            &made.good.key,
            HOST,
            now,
        ))
    };
    assert_eq!(
        at(made.expires_at + Days::days(1)),
        ["stop:own-certificate-expired"]
    );
    assert_eq!(
        at(Utc::now() - Days::days(2)),
        ["stop:own-certificate-not-yet-valid"]
    );
    let expired = findings_at(
        &made.good.certificate,
        &made.good.key,
        HOST,
        made.expires_at + Days::days(1),
    );
    assert_eq!(
        expired[0].message,
        format!(
            "The certificate in cert.pem expired on {}, so browsers refuse it.",
            made.expires_on
        )
    );
    Ok(())
}

#[test]
fn one_that_expires_within_14_days_is_served_with_a_warning() -> TestResult {
    let made = Made::new()?;
    let findings = findings_of(&made.soon);
    assert_eq!(
        ids_of(&findings),
        ["warn:own-certificate-expiring", "ok:own-certificate-valid"]
    );
    let message = &findings[0].message;
    assert!(
        message.starts_with("The certificate in cert.pem expires on ")
            && (message.ends_with(", in 6 days.") || message.ends_with(", in 7 days.")),
        "{message}"
    );
    assert_eq!(EXPIRY_WARN_DAYS, 14);
    Ok(())
}

#[test]
fn a_key_with_a_passphrase_stops_it_nginx_cannot_type_one() -> TestResult {
    let made = Made::new()?;
    assert_eq!(
        ids_of(&findings_of(&made.encrypted)),
        ["stop:own-certificate-key-passphrase"]
    );
    let label = format!("RSA {}", private_key_label());
    let legacy = format!(
        "{}\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,00\n\nAAAA\n{}\n",
        begin(&label),
        end(&label)
    );
    assert_eq!(
        ids_of(&findings_at(
            &made.good.certificate,
            &legacy,
            HOST,
            Utc::now()
        )),
        ["stop:own-certificate-key-passphrase"]
    );
    Ok(())
}

#[test]
fn no_certificate_or_no_key_in_pem_form_stops_it_and_so_does_one_that_cannot_be_read() -> TestResult
{
    let made = Made::new()?;
    let now = Utc::now();
    let certificate = |text: &str| ids_of(&findings_at(text, &made.good.key, HOST, now));
    let key = |text: &str| ids_of(&findings_at(&made.good.certificate, text, HOST, now));
    assert_eq!(
        certificate("MIIB binary"),
        ["stop:own-certificate-no-certificate"]
    );
    let block = |body: &str| format!("{}\n{body}\n{}\n", begin("CERTIFICATE"), end("CERTIFICATE"));
    assert_eq!(
        certificate(&block("AAAA")),
        ["stop:own-certificate-unreadable"]
    );
    // Characters no certificate holds, or no end: not a block at all.
    assert_eq!(
        certificate(&block("!!!!")),
        ["stop:own-certificate-no-certificate"]
    );
    assert_eq!(
        certificate(&begin("CERTIFICATE")),
        ["stop:own-certificate-no-certificate"]
    );
    assert_eq!(key(""), ["stop:own-certificate-no-key"]);
    let label = private_key_label();
    assert_eq!(
        key(&format!("{}\nAAAA\n{}\n", begin(&label), end(&label))),
        ["stop:own-certificate-key-unreadable"]
    );
    let unreadable = findings_at(
        &format!("{}{}", block("AAAA"), block("A")),
        &made.good.key,
        HOST,
        now,
    );
    assert_eq!(
        unreadable[0].message,
        "cert.pem (SSL_CERTIFICATE_FILE) holds 2 blocks marked as a certificate that cannot be read as one."
    );
    assert_eq!(
        findings_at("", "", HOST, now)
            .iter()
            .map(|entry| entry.message.clone())
            .collect::<Vec<_>>(),
        [
            "cert.pem (SSL_CERTIFICATE_FILE) holds no certificate in PEM form (-----BEGIN CERTIFICATE-----).",
            "key.pem (SSL_CERTIFICATE_KEY_FILE) holds no private key in PEM form (-----BEGIN PRIVATE KEY-----).",
        ]
    );
    assert_eq!(
        findings_of(&made.encrypted)[0].message,
        "The private key in key.pem (SSL_CERTIFICATE_KEY_FILE) needs a passphrase, which nginx cannot type."
    );
    Ok(())
}

#[test]
fn with_neither_setting_there_is_nothing_to_read() {
    assert_eq!(
        read_in_ingress(&env_of(&[("HOST", HOST)]), Utc::now()),
        None
    );
}

#[test]
fn a_pair_that_passes_is_read_with_when_it_expires() -> TestResult {
    let made = Made::new()?;
    let (certificate, key) = made.write_pair("good", &made.good)?;
    let read = read_in_ingress(
        &env_for(&shown(&certificate), &shown(&key), &format!("{HOST}:443")),
        Utc::now(),
    )
    .ok_or("nothing read")?;
    assert_eq!(read.hostname, HOST);
    assert_eq!(read.certificate_file, shown(&certificate));
    assert_eq!(read.key_file, shown(&key));
    assert_eq!(
        read.certificate_pem.as_deref(),
        Some(made.good.certificate.as_str())
    );
    assert_eq!(read.key_pem.as_deref(), Some(made.good.key.as_str()));
    assert_eq!(read.expires_at, Some(made.expires_at));
    assert_eq!(ids_of(&read.findings), ["ok:own-certificate-valid"]);
    assert!(read.findings[0].message.contains(&format!(
        "the certificate in {}, issued by",
        shown(&certificate)
    )));
    Ok(())
}

#[test]
fn a_pair_that_does_not_pass_is_not_handed_on() -> TestResult {
    let made = Made::new()?;
    let certificate = made.write("good.crt", &made.good.certificate)?;
    let key = made.write("other.key", &made.other.key)?;
    let read = read_in_ingress(
        &env_for(&shown(&certificate), &shown(&key), HOST),
        Utc::now(),
    )
    .ok_or("nothing read")?;
    assert_eq!(read.certificate_pem, None);
    assert_eq!(read.key_pem, None);
    assert_eq!(read.expires_at, None);
    assert_eq!(
        ids_of(&read.findings),
        ["stop:own-certificate-key-mismatch"]
    );
    Ok(())
}

#[test]
fn one_setting_without_the_other_or_no_host_stops_it() -> TestResult {
    let made = Made::new()?;
    let (certificate, key) = made.write_pair("good", &made.good)?;
    let now = Utc::now();
    let certificate_only = read_in_ingress(
        &env_of(&[
            ("SSL_CERTIFICATE_FILE", &shown(&certificate)),
            ("HOST", HOST),
        ]),
        now,
    )
    .ok_or("nothing read")?;
    assert_eq!(
        certificate_only.findings,
        [Finding {
            id: "own-certificate-incomplete",
            level: Level::Stop,
            message: "SSL_CERTIFICATE_FILE is set and SSL_CERTIFICATE_KEY_FILE is not: the ingress needs both the certificate and its private key.".to_string(),
        }]
    );
    assert_eq!(certificate_only.key_file, "");
    let key_only = read_in_ingress(
        &env_of(&[("SSL_CERTIFICATE_KEY_FILE", &shown(&key)), ("HOST", HOST)]),
        now,
    )
    .ok_or("nothing read")?;
    assert_eq!(
        key_only.findings[0].message,
        "SSL_CERTIFICATE_KEY_FILE is set and SSL_CERTIFICATE_FILE is not: the ingress needs both the certificate and its private key."
    );
    assert_eq!(key_only.certificate_file, "");
    let no_host = read_in_ingress(&env_for(&shown(&certificate), &shown(&key), ""), now)
        .ok_or("nothing read")?;
    assert_eq!(
        no_host.findings,
        [Finding {
            id: "own-certificate-no-host",
            level: Level::Stop,
            message: "HOST is empty, so there is no name to serve your own certificate for."
                .to_string(),
        }]
    );
    let path_host = read_in_ingress(&env_for(&shown(&certificate), &shown(&key), "a/b"), now)
        .ok_or("nothing read")?;
    assert_eq!(
        path_host.findings[0].message,
        "HOST's name, a/b, cannot name the files nginx serves your own certificate from."
    );
    // An address names the files, an IPv6 one in its brackets or without.
    for host in ["203.0.113.10", "[2001:db8::1]:443", "2001:db8::1"] {
        let read = read_in_ingress(&env_for(&shown(&certificate), &shown(&key), host), now)
            .ok_or("nothing read")?;
        assert_eq!(
            ids_of(&read.findings),
            ["stop:own-certificate-wrong-name"],
            "{host}"
        );
    }
    Ok(())
}

#[test]
fn a_relative_path_outside_the_certs_folder_names_nothing_the_ingress_has() -> TestResult {
    let read = read_in_ingress(
        &env_of(&[
            ("SSL_CERTIFICATE_FILE", "./oneuptime.crt"),
            ("SSL_CERTIFICATE_KEY_FILE", "./certs/../config.env"),
            ("HOST", HOST),
        ]),
        Utc::now(),
    )
    .ok_or("nothing read")?;
    assert_eq!(
        ids_of(&read.findings),
        [
            "stop:own-certificate-outside-certs-folder",
            "stop:own-certificate-outside-certs-folder"
        ]
    );
    assert_eq!(read.certificate_file, "/etc/oneuptime/oneuptime.crt");
    assert_eq!(
        read.findings[0].message,
        "SSL_CERTIFICATE_FILE=./oneuptime.crt names a file outside the certs folder beside config.env, the only folder Docker Compose mounts in the ingress."
    );
    // Inside it, a file that is not there is said as missing.
    let inside = read_in_ingress(
        &env_of(&[
            ("SSL_CERTIFICATE_FILE", "./certs/no-such.crt"),
            ("SSL_CERTIFICATE_KEY_FILE", "certs/no-such.key"),
            ("HOST", HOST),
        ]),
        Utc::now(),
    )
    .ok_or("nothing read")?;
    assert_eq!(
        ids_of(&inside.findings),
        [
            "stop:own-certificate-file-missing",
            "stop:own-certificate-file-missing"
        ]
    );
    Ok(())
}

#[test]
fn a_file_that_is_not_there_a_folder_a_file_too_large_and_one_that_cannot_be_read_are_each_said(
) -> TestResult {
    let made = Made::new()?;
    let key = made.write("good.key", &made.good.key)?;
    let large = made.path("large.crt");
    std::fs::write(&large, vec![b'A'; usize::try_from(MAXIMUM_FILE_BYTES)? + 1])?;
    let now = Utc::now();
    let missing = made.path("missing.crt");
    let read = read_in_ingress(&env_for(&shown(&missing), &shown(&key), HOST), now)
        .ok_or("nothing read")?;
    assert_eq!(
        read.findings,
        [Finding {
            id: "own-certificate-file-missing",
            level: Level::Stop,
            message: format!(
                "SSL_CERTIFICATE_FILE names {}, which does not exist.",
                shown(&missing)
            ),
        }]
    );
    let read = read_in_ingress(
        &env_for(&shown(made.directory.path()), &shown(&large), HOST),
        now,
    )
    .ok_or("nothing read")?;
    assert_eq!(
        ids_of(&read.findings),
        [
            "stop:own-certificate-not-a-file",
            "stop:own-certificate-file-too-large"
        ]
    );
    assert_eq!(
        read.findings[1].message,
        format!(
            "SSL_CERTIFICATE_KEY_FILE names {}, which is larger than 1 MB: no certificate or key is.",
            shown(&large)
        )
    );
    // A name too long for the file system, and a file the kernel will not read.
    let long = format!("/{}", "a".repeat(300));
    let read =
        read_in_ingress(&env_for(&long, "/proc/self/mem", HOST), now).ok_or("nothing read")?;
    assert_eq!(
        read.findings
            .iter()
            .map(|entry| (entry.id, entry.message.clone()))
            .collect::<Vec<_>>(),
        [
            (
                "own-certificate-file-unreadable",
                format!("SSL_CERTIFICATE_FILE names {long}, which cannot be read (ENAMETOOLONG).")
            ),
            (
                "own-certificate-file-unreadable",
                "SSL_CERTIFICATE_KEY_FILE names /proc/self/mem, which cannot be read (EIO)."
                    .to_string()
            ),
        ]
    );
    Ok(())
}

#[test]
fn a_pair_that_passes_is_copied_into_server_certs_as_hosts_name_the_key_readable_by_its_owner_alone_and_again_only_when_it_changes(
) -> TestResult {
    let made = Made::new()?;
    let certificates = tempfile::Builder::new().prefix("nginx-certs-").tempdir()?;
    let (certificate, key) = made.write_pair("served", &made.good)?;
    let env = env_for(&shown(&certificate), &shown(&key), "OneUptime.Acme.com");
    let served = |extension: &str| {
        certificates
            .path()
            .join("ServerCerts")
            .join(format!("{HOST}.{extension}"))
    };
    let now = Utc::now();
    let first = install(&env, certificates.path(), now)?;
    assert!(first.installed);
    assert!(first.changed);
    assert_eq!(
        std::fs::read_to_string(served("crt"))?,
        made.good.certificate
    );
    assert_eq!(std::fs::read_to_string(served("key"))?, made.good.key);
    assert_eq!(mode_of(&served("key"))?, 0o600);
    assert_eq!(mode_of(&served("crt"))?, 0o644);
    let again = install(&env, certificates.path(), now)?;
    assert!(again.installed);
    assert!(!again.changed);
    // Renewed: a new certificate and key over the old files.
    made.write_pair("served", &made.other)?;
    assert!(install(&env, certificates.path(), now)?.changed);
    assert_eq!(std::fs::read_to_string(served("key"))?, made.other.key);
    // A renewed certificate with the old key: not copied, so nginx keeps the
    // pair it has.
    made.write("served.crt", &made.good.certificate)?;
    let refused = install(&env, certificates.path(), now)?;
    assert!(!refused.installed);
    assert_eq!(
        ids_of(&refused.read.ok_or("nothing read")?.findings),
        ["stop:own-certificate-key-mismatch"]
    );
    assert_eq!(
        std::fs::read_to_string(served("crt"))?,
        made.other.certificate
    );
    assert_eq!(std::fs::read_to_string(served("key"))?, made.other.key);
    // No temporary file is left beside them.
    let mut names: Vec<String> = std::fs::read_dir(certificates.path().join("ServerCerts"))?
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, [format!("{HOST}.crt"), format!("{HOST}.key")]);
    // Without the settings, nothing is read or copied.
    assert_eq!(
        install(&Env::new(), certificates.path(), now)?,
        Installed {
            installed: false,
            changed: false,
            read: None
        }
    );
    // A folder that cannot be made fails the copy.
    let not_a_folder = made.write("not-a-folder", "")?;
    made.write_pair("served", &made.good)?;
    assert!(install(&env, &not_a_folder, now).is_err());
    Ok(())
}

#[test]
fn check_without_the_settings_says_there_is_nothing_of_yours_to_serve() {
    assert_eq!(
        command(&["--check"], &env_of(&[("HOST", HOST)])),
        (
            0,
            "none|own-certificate-not-set|SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE are not set: HOST is served with no certificate of your own.|\n".to_string(),
            String::new()
        )
    );
}

#[test]
fn check_prints_a_line_for_each_finding_with_its_fix_and_never_what_the_files_hold() -> TestResult {
    let made = Made::new()?;
    let certificate = made.write("soon.crt", &made.soon.certificate)?;
    let key = made.write("other.key", &made.other.key)?;
    let (status, out, err) = command(
        &["--check"],
        &env_for(&shown(&certificate), &shown(&key), HOST),
    );
    assert_eq!(status, 0);
    assert_eq!(err, "");
    assert_eq!(
        out.lines().filter(|line| !line.is_empty()).collect::<Vec<_>>(),
        [format!(
            "stop|own-certificate-key-mismatch|The private key in {} is not the key of the certificate in {}, so nginx cannot serve them.|Put the key the certificate was issued with in the files SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE name: for a pair, openssl x509 -noout -pubkey -in cert.pem and openssl pkey -pubout -in key.pem print the same public key.",
            shown(&key),
            shown(&certificate)
        )]
    );
    assert!(!out.contains("KEY-----"));
    Ok(())
}

#[test]
fn install_copies_a_pair_that_passes_and_says_which_certificate_host_is_served_with_one_that_does_not_it_says_why_and_exits_0_all_the_same(
) -> TestResult {
    let made = Made::new()?;
    let certificates = tempfile::Builder::new().prefix("nginx-certs-").tempdir()?;
    let folder = shown(certificates.path());
    let (certificate, key) = made.write_pair("good", &made.good)?;
    let (status, out, err) = command(
        &["--install", &folder],
        &env_for(&shown(&certificate), &shown(&key), HOST),
    );
    assert_eq!(status, 0, "{err}");
    assert!(
        out.starts_with(&format!(
            "[ingress] HOST ({HOST}) is served with the certificate in "
        )),
        "{out}"
    );
    let served = certificates
        .path()
        .join("ServerCerts")
        .join(format!("{HOST}.crt"));
    assert!(served.exists());
    let (certificate, key) = made.write_pair("elsewhere", &made.elsewhere)?;
    let (status, out, err) = command(
        &["--install", &folder],
        &env_for(&shown(&certificate), &shown(&key), HOST),
    );
    assert_eq!(status, 0);
    assert_eq!(out, "");
    assert!(
        err.starts_with(&format!(
            "[ingress] Not serving your own certificate for HOST: The certificate in {} is for status.example.org, which does not cover oneuptime.acme.com, HOST's name, so browsers refuse it. Put a certificate whose names cover HOST in the files SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE name",
            shown(&certificate)
        )),
        "{err}"
    );
    // The pair it had is kept.
    assert_eq!(std::fs::read_to_string(&served)?, made.good.certificate);
    // Without the settings it says nothing; a folder that cannot be made,
    // it says so, and exits 0 all the same.
    assert_eq!(
        command(&["--install"], &Env::new()),
        (0, String::new(), String::new())
    );
    let not_a_folder = made.write("not-a-folder", "")?;
    let (certificate, key) = made.write_pair("good", &made.good)?;
    let (status, out, err) = command(
        &["--install", &shown(&not_a_folder)],
        &env_for(&shown(&certificate), &shown(&key), HOST),
    );
    assert_eq!((status, out.as_str()), (0, ""));
    assert!(
        err.starts_with("[ingress] Could not copy your own certificate for HOST to disk: "),
        "{err}"
    );
    Ok(())
}

#[test]
fn anything_else_is_a_usage_error() {
    let (status, out, err) = command(&[], &Env::new());
    assert_eq!(status, 2);
    assert_eq!(out, "");
    assert_eq!(
        err,
        "Usage: oneuptime-ingress host-certificate --check | --install [certificates folder]\n"
    );
}
