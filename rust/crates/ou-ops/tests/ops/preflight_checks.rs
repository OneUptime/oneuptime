//! Comprehensive tests for `preflight_checks/{mod,certificates,settings_and_dns}.rs`.

use std::collections::HashMap;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpListener};
use std::os::unix::fs::{symlink, PermissionsExt};

use chrono::Utc;
use ou_ops::doctor::finding::Finding;
use ou_ops::preflight_checks::{
    closest_name, critical_queues_left_out, daemon_proxy_findings, data_disk_findings,
    default_is_port_in_use, default_lookup_host, detected_local_ipv4, disk_at, disks_of,
    dns_findings, docker_boot_findings, known_setting_names, larger_disk_of, mounted_disks,
    outbound_proxy_findings, own_certificate_findings, port_findings, preflight_message_of,
    proxy_host_of, published_ports_of, running_services_of, scale_tier_running_findings,
    scale_tier_start_findings, services_to_start, setting_agreement_findings,
    setting_name_findings, setting_value_findings, ssl_findings, tls_setting_in_config_findings,
    trusted_ca_file_findings, trusted_ca_file_of, DaemonInfo, DiskInfo, DnsLookup, HostInfo,
};
use ou_ops::runner::Finished;
use ou_ops::settings::{Environment, Settings};
use rcgen::{CertificateParams, DistinguishedName, DnType, KeyPair, SanType};
use serde_json::json;

use crate::common::{FakeRunner, TestResult};

fn make_cert(
    sans: Vec<SanType>,
    cn: Option<&str>,
    org: Option<&str>,
    not_before_days: i64,
    not_after_days: i64,
) -> Result<(String, String), Box<dyn std::error::Error>> {
    let mut params = CertificateParams::default();
    params.subject_alt_names = sans;
    let mut dn = DistinguishedName::new();
    if let Some(o) = org {
        dn.push(DnType::OrganizationName, o);
    }
    if let Some(c) = cn {
        dn.push(DnType::CommonName, c);
    }
    params.distinguished_name = dn;
    let now = std::time::SystemTime::now();
    let shift = |days: i64| {
        let secs = days.unsigned_abs() * 86_400;
        if days >= 0 {
            now + std::time::Duration::from_secs(secs)
        } else {
            now - std::time::Duration::from_secs(secs)
        }
    };
    params.not_before = shift(not_before_days).into();
    params.not_after = shift(not_after_days).into();
    let key = KeyPair::generate()?;
    let cert = params.self_signed(&key)?;
    Ok((cert.pem(), key.serialize_pem()))
}

#[test]
fn certificates_ssl_trusted_ca_tls_settings_and_own_certificate_cover_all_branches() -> TestResult {
    let dir = tempfile::tempdir()?;
    let now = Utc::now();

    // 1. ssl_findings
    assert!(ssl_findings(&Settings::parse("PROVISION_SSL=false\n")).is_empty());
    let f_empty = ssl_findings(&Settings::parse("PROVISION_SSL=true\n"));
    assert_eq!(f_empty[0].id.as_deref(), Some("lets-encrypt-email-missing"));
    let f_bad = ssl_findings(&Settings::parse(
        "PROVISION_SSL=true\nLETS_ENCRYPT_NOTIFICATION_EMAIL=not-an-email\nLETS_ENCRYPT_ACCOUNT_KEY=not-valid-base64-pem\n",
    ));
    assert!(f_bad
        .iter()
        .any(|f| f.id.as_deref() == Some("lets-encrypt-email-invalid")));
    assert!(f_bad
        .iter()
        .any(|f| f.id.as_deref() == Some("lets-encrypt-account-key-invalid")));

    // 2. tls_setting_in_config_findings
    let f_tls = tls_setting_in_config_findings(&Settings::parse(
        "NODE_TLS_REJECT_UNAUTHORIZED=0\nNODE_EXTRA_CA_CERTS=/etc/ssl/ca.pem\n",
    ));
    assert_eq!(f_tls.len(), 2);

    // 3. trusted_ca_file_of & trusted_ca_file_findings
    assert_eq!(trusted_ca_file_of(&Settings::parse(""), dir.path()), None);
    assert!(trusted_ca_file_of(
        &Settings::parse("TRUSTED_CA_CERTIFICATES_FILE=~/ca.pem\n"),
        dir.path()
    )
    .is_some());

    // Missing file & directory instead of file
    let f_miss = trusted_ca_file_findings(
        &Settings::parse("TRUSTED_CA_CERTIFICATES_FILE=./missing.pem\n"),
        dir.path(),
        now,
    );
    assert_eq!(f_miss[0].id.as_deref(), Some("trusted-ca-file-missing"));
    let subdir = dir.path().join("adir");
    fs::create_dir(&subdir)?;
    let f_dir = trusted_ca_file_findings(
        &Settings::parse("TRUSTED_CA_CERTIFICATES_FILE=./adir\n"),
        dir.path(),
        now,
    );
    assert_eq!(f_dir[0].id.as_deref(), Some("trusted-ca-file-not-a-file"));

    // No cert block
    let nocert = dir.path().join("nocert.pem");
    fs::write(&nocert, "just text\n")?;
    assert_eq!(
        trusted_ca_file_findings(
            &Settings::parse("TRUSTED_CA_CERTIFICATES_FILE=./nocert.pem\n"),
            dir.path(),
            now,
        )[0]
        .id
        .as_deref(),
        Some("trusted-ca-file-no-certificate")
    );

    // Expired cert + expiring cert (1 day) + valid cert + invalid block + private key + 0600 perms
    let (exp_pem, key_pem) = make_cert(vec![], Some("Expired CA"), Some("Org"), -30, -2)?;
    let (soon_pem, _) = make_cert(vec![], Some("Soon CA"), None, -10, 1)?;
    let (ok_pem, _) = make_cert(vec![], Some("Good CA"), Some("GoodOrg"), -10, 120)?;
    let bundle_path = dir.path().join("bundle.pem");
    let bad_block = "-----BEGIN CERTIFICATE-----\nQUJD\n-----END CERTIFICATE-----\n";
    fs::write(
        &bundle_path,
        format!("{exp_pem}\n{soon_pem}\n{ok_pem}\n{bad_block}\n{bad_block}\n{key_pem}\n"),
    )?;
    fs::set_permissions(&bundle_path, fs::Permissions::from_mode(0o600))?;
    let f_bundle = trusted_ca_file_findings(
        &Settings::parse("TRUSTED_CA_CERTIFICATES_FILE=./bundle.pem\n"),
        dir.path(),
        now,
    );
    let ids: Vec<&str> = f_bundle.iter().filter_map(|f| f.id.as_deref()).collect();
    assert!(
        ids.contains(&"trusted-ca-file-invalid-certificates"),
        "{ids:?}"
    );
    assert!(ids.contains(&"trusted-ca-certificate-expiry"), "{ids:?}");
    assert!(ids.contains(&"trusted-ca-file-private-key"), "{ids:?}");
    assert!(ids.contains(&"trusted-ca-file-permissions"), "{ids:?}");
    assert!(ids.contains(&"trusted-ca-file-valid"), "{ids:?}");

    // 4. own_certificate_findings: every guard & pair check
    assert!(own_certificate_findings(&Settings::parse(""), dir.path(), now).is_empty());
    let f_inc = own_certificate_findings(
        &Settings::parse("PROVISION_SSL=true\nSSL_CERTIFICATE_FILE=./certs/a.crt\n"),
        dir.path(),
        now,
    );
    assert!(f_inc
        .iter()
        .any(|f| f.id.as_deref() == Some("own-certificate-with-provision-ssl")));
    assert!(f_inc
        .iter()
        .any(|f| f.id.as_deref() == Some("own-certificate-incomplete")));

    let f_no_host = own_certificate_findings(
        &Settings::parse(
            "SSL_CERTIFICATE_FILE=./certs/a.crt\nSSL_CERTIFICATE_KEY_FILE=./certs/a.key\n",
        ),
        dir.path(),
        now,
    );
    assert!(f_no_host
        .iter()
        .any(|f| f.id.as_deref() == Some("own-certificate-no-host")));

    let certs_dir = dir.path().join("certs");
    fs::create_dir(&certs_dir)?;
    let abs_inside = certs_dir.join("abs.crt");
    fs::write(&abs_inside, "")?;
    let outside = dir.path().join("outside.key");
    fs::write(&outside, "")?;
    let f_out = own_certificate_findings(
        &Settings::parse(&format!(
            "HOST=app.example.com\nSSL_CERTIFICATE_FILE={}\nSSL_CERTIFICATE_KEY_FILE={}\n",
            abs_inside.display(),
            outside.display()
        )),
        dir.path(),
        now,
    );
    assert_eq!(
        f_out
            .iter()
            .filter(|f| f.id.as_deref() == Some("own-certificate-outside-certs-folder"))
            .count(),
        2
    );

    // Symlink pointing outside certs folder
    let link_in_certs = certs_dir.join("link.crt");
    symlink(&outside, &link_in_certs)?;
    let f_sym = own_certificate_findings(
        &Settings::parse("HOST=app.example.com\nSSL_CERTIFICATE_FILE=./certs/link.crt\nSSL_CERTIFICATE_KEY_FILE=./certs/missing.key\n"),
        dir.path(),
        now,
    );
    assert!(f_sym
        .iter()
        .any(|f| f.id.as_deref() == Some("own-certificate-outside-certs-folder")));
    assert!(f_sym
        .iter()
        .any(|f| f.id.as_deref() == Some("own-certificate-file-missing")));

    // Directory & >1MB file
    fs::create_dir(certs_dir.join("dir.crt"))?;
    fs::write(certs_dir.join("huge.key"), vec![b'a'; 1_048_577])?;
    let f_shape = own_certificate_findings(
        &Settings::parse("HOST=app.example.com\nSSL_CERTIFICATE_FILE=./certs/dir.crt\nSSL_CERTIFICATE_KEY_FILE=./certs/huge.key\n"),
        dir.path(),
        now,
    );
    assert!(f_shape
        .iter()
        .any(|f| f.id.as_deref() == Some("own-certificate-not-a-file")));
    assert!(f_shape
        .iter()
        .any(|f| f.id.as_deref() == Some("own-certificate-file-too-large")));

    // No cert + encrypted key
    fs::write(certs_dir.join("empty.crt"), "no pem")?;
    fs::write(
        certs_dir.join("enc.key"),
        "-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED PRIVATE KEY-----\n",
    )?;
    let f_enc = own_certificate_findings(
        &Settings::parse("HOST=app.example.com\nSSL_CERTIFICATE_FILE=./certs/empty.crt\nSSL_CERTIFICATE_KEY_FILE=./certs/enc.key\n"),
        dir.path(),
        now,
    );
    assert!(f_enc
        .iter()
        .any(|f| f.id.as_deref() == Some("own-certificate-no-certificate")));
    assert!(f_enc
        .iter()
        .any(|f| f.id.as_deref() == Some("own-certificate-key-passphrase")));

    // Corrupt cert + no key + unreadable key
    fs::write(certs_dir.join("bad.crt"), bad_block)?;
    fs::write(certs_dir.join("nokey.key"), "nothing")?;
    let f_bad_pair = own_certificate_findings(
        &Settings::parse("HOST=app.example.com\nSSL_CERTIFICATE_FILE=./certs/bad.crt\nSSL_CERTIFICATE_KEY_FILE=./certs/nokey.key\n"),
        dir.path(),
        now,
    );
    assert!(f_bad_pair
        .iter()
        .any(|f| f.id.as_deref() == Some("own-certificate-unreadable")));
    assert!(f_bad_pair
        .iter()
        .any(|f| f.id.as_deref() == Some("own-certificate-no-key")));

    fs::write(
        certs_dir.join("badkey.key"),
        "-----BEGIN PRIVATE KEY-----\nnot-valid-der\n-----END PRIVATE KEY-----\n",
    )?;
    let f_bad_key = own_certificate_findings(
        &Settings::parse("HOST=app.example.com\nSSL_CERTIFICATE_FILE=./certs/bad.crt\nSSL_CERTIFICATE_KEY_FILE=./certs/badkey.key\n"),
        dir.path(),
        now,
    );
    assert!(f_bad_key
        .iter()
        .any(|f| f.id.as_deref() == Some("own-certificate-key-unreadable")));

    // Expired & not-yet-valid & wrong name & mismatch & not-first chain
    let (leaf_pem, leaf_key) = make_cert(
        vec![
            SanType::DnsName("*.example.com".try_into()?),
            SanType::IpAddress(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))),
            SanType::IpAddress(IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1))),
        ],
        None,
        Some("LeafOrg"),
        -5,
        5, // expiring in 5 days!
    )?;
    let (other_pem, other_key) = make_cert(vec![], Some("cn-only.example.org"), None, 5, 60)?; // not yet valid!

    // Chain reversed (other first, leaf second) with leaf_key -> own-certificate-not-first + not-yet-valid + wrong-name
    fs::write(
        certs_dir.join("rev.crt"),
        format!("{other_pem}\n{leaf_pem}"),
    )?;
    fs::write(certs_dir.join("leaf.key"), &leaf_key)?;
    fs::set_permissions(
        certs_dir.join("leaf.key"),
        fs::Permissions::from_mode(0o644),
    )?;
    let f_rev = own_certificate_findings(
        &Settings::parse("HOST=app.example.com:8443\nHTTP_PROTOCOL=http\nSSL_CERTIFICATE_FILE=./certs/rev.crt\nSSL_CERTIFICATE_KEY_FILE=./certs/leaf.key\n"),
        dir.path(),
        now,
    );
    assert!(f_rev
        .iter()
        .any(|f| f.id.as_deref() == Some("own-certificate-not-yet-valid")));
    assert!(f_rev
        .iter()
        .any(|f| f.id.as_deref() == Some("own-certificate-wrong-name")));
    assert!(f_rev
        .iter()
        .any(|f| f.id.as_deref() == Some("own-certificate-not-first")));
    assert!(f_rev
        .iter()
        .any(|f| f.id.as_deref() == Some("own-certificate-key-permissions")));
    assert!(f_rev
        .iter()
        .any(|f| f.id.as_deref() == Some("own-certificate-http-protocol")));

    // Mismatched key + expired cert
    fs::write(certs_dir.join("exp.crt"), &exp_pem)?;
    fs::write(certs_dir.join("other.key"), &other_key)?;
    let f_mm = own_certificate_findings(
        &Settings::parse("HOST=app.example.com\nHTTP_PROTOCOL=https\nSSL_CERTIFICATE_FILE=./certs/exp.crt\nSSL_CERTIFICATE_KEY_FILE=./certs/other.key\n"),
        dir.path(),
        now,
    );
    assert!(f_mm
        .iter()
        .any(|f| f.id.as_deref() == Some("own-certificate-expired")));
    assert!(f_mm
        .iter()
        .any(|f| f.id.as_deref() == Some("own-certificate-key-mismatch")));

    // Valid wildcard + IPv4 + IPv6 matching + expiring soon warning
    fs::write(certs_dir.join("leaf.crt"), &leaf_pem)?;
    fs::set_permissions(
        certs_dir.join("leaf.key"),
        fs::Permissions::from_mode(0o600),
    )?;
    for host in ["sub.example.com", "10.0.0.1", "[2001:db8::1]:443"] {
        let f_ok = own_certificate_findings(
            &Settings::parse(&format!(
                "HOST={host}\nHTTP_PROTOCOL=https\nSSL_CERTIFICATE_FILE=./certs/leaf.crt\nSSL_CERTIFICATE_KEY_FILE=./certs/leaf.key\n"
            )),
            dir.path(),
            now,
        );
        assert!(
            f_ok.iter()
                .any(|f| f.id.as_deref() == Some("own-certificate-valid")),
            "{host}: {f_ok:?}"
        );
        assert!(
            f_ok.iter()
                .any(|f| f.id.as_deref() == Some("own-certificate-expiring")),
            "{host}: {f_ok:?}"
        );
    }
    Ok(())
}

#[test]
fn disk_docker_boot_proxy_ports_and_scale_tiers_cover_all_branches() -> TestResult {
    let dir = tempfile::tempdir()?;

    // 1. Disk helpers
    let df_out = "Filesystem 1024-blocks Used Available Capacity Mounted on\n\
                  /dev/sda1 50000000 10000000 40000000 20% /\n\
                  /dev/loop0 100000000 0 100000000 0% /snap/foo\n\
                  /dev/nvme1n1 200000000 10000000 190000000 5% /mnt/big data\n\
                  tmpfs 10000 0 10000 0% /run\n";
    let parsed_disks = disks_of(df_out);
    assert_eq!(parsed_disks.len(), 4);
    assert_eq!(parsed_disks[2].mount_point, "/mnt/big data");

    let runner_df = FakeRunner::new(&[
        ("df -Pk /var/lib/docker", Finished::exited(0, df_out)),
        ("df -Pkl", Finished::exited(0, df_out)),
    ]);
    assert!(disk_at(&runner_df, "  ").is_none());
    let d_at = disk_at(&runner_df, "/var/lib/docker");
    assert!(d_at.is_some());
    let m_disks = mounted_disks(&runner_df);
    assert_eq!(m_disks.len(), 2); // loop0 & tmpfs filtered out
    let small = DiskInfo {
        device: "/dev/sda1".to_string(),
        total_bytes: 50_000_000_000,
        free_bytes: 40_000_000_000,
        mount_point: "/".to_string(),
    };
    assert!(larger_disk_of(&small, &m_disks).is_some());
    let f_disk = data_disk_findings(&runner_df, Some(&small), "/var/lib/docker");
    assert_eq!(f_disk[0].id.as_deref(), Some("docker-data-disk-small"));

    // 2. docker_boot_findings
    let _ = HostInfo::current();
    let host_linux = HostInfo {
        platform: "linux".to_string(),
        hostname: "srv-1".to_string(),
        systemd: true,
    };
    let daemon = DaemonInfo {
        name: "srv-1".to_string(),
        rootless: false,
    };
    let host_no_sysd = HostInfo {
        systemd: false,
        ..host_linux.clone()
    };
    assert!(docker_boot_findings(&FakeRunner::default(), &daemon, &host_no_sysd, false).is_empty());
    assert_eq!(
        docker_boot_findings(&FakeRunner::default(), &daemon, &host_no_sysd, true)[0]
            .id
            .as_deref(),
        Some("docker-boot-unknown")
    );
    let rootless = DaemonInfo {
        rootless: true,
        ..daemon.clone()
    };
    assert_eq!(
        docker_boot_findings(&FakeRunner::default(), &rootless, &host_linux, true)[0]
            .id
            .as_deref(),
        Some("docker-boot-unknown")
    );
    for (stdout, expected_id) in [
        (
            "ActiveState=inactive\nUnitFileState=enabled\n",
            Some("docker-boot-unknown"),
        ),
        ("ActiveState=active\nUnitFileState=enabled\n", None),
        (
            "ActiveState=active\nUnitFileState=disabled\n",
            Some("docker-boot-disabled"),
        ),
        (
            "ActiveState=active\nUnitFileState=masked\n",
            Some("docker-boot-masked"),
        ),
        (
            "ActiveState=active\nUnitFileState=static\n",
            Some("docker-boot-unknown"),
        ),
    ] {
        let r = FakeRunner::new(&[("systemctl", Finished::exited(0, stdout))]);
        let res = docker_boot_findings(&r, &daemon, &host_linux, true);
        assert_eq!(res.first().and_then(|f| f.id.as_deref()), expected_id);
    }
    // What systemctl says of its failure, its error before its answer.
    for (stdout, stderr, said) in [
        (
            "an answer\n",
            "\n  Failed to connect to bus  \nmore\n",
            "Failed to connect to bus",
        ),
        ("only an answer\n", "", "only an answer"),
        ("", "", "no answer"),
    ] {
        let failed = Finished {
            stderr: stderr.to_string(),
            ..Finished::exited(1, stdout)
        };
        let r = FakeRunner::new(&[("systemctl", failed)]);
        let messages: Vec<String> = docker_boot_findings(&r, &daemon, &host_linux, true)
            .into_iter()
            .map(|finding| finding.message)
            .collect();
        assert_eq!(messages, [format!("Could not tell whether Docker starts at boot: systemctl said {said}. OneUptime comes back after a reboot only if Docker does, so make sure it starts at every boot.")]);
        assert!(docker_boot_findings(&r, &daemon, &host_linux, false).is_empty());
    }
    let without_systemctl =
        docker_boot_findings(&FakeRunner::default(), &daemon, &host_linux, true);
    assert!(without_systemctl[0]
        .message
        .contains("systemctl said not-found."));

    // 3. proxy_host_of, daemon_proxy_findings, outbound_proxy_findings
    assert_eq!(
        proxy_host_of("user:pass@proxy.corp:3128")
            .map(|p| p.shown)
            .as_deref(),
        Some("proxy.corp:3128")
    );
    assert_eq!(
        proxy_host_of("https://[2001:db8::1]")
            .map(|p| p.shown)
            .as_deref(),
        Some("[2001:db8::1]:443")
    );

    let shell_all: HashMap<String, String> =
        [("all_proxy".to_string(), "http://127.0.0.1:8888".to_string())]
            .into_iter()
            .collect();
    let r_info_fail = FakeRunner::new(&[("docker info", Finished::exited(1, ""))]);
    let f_p1 = outbound_proxy_findings(&shell_all, &Settings::parse(""), Some(&r_info_fail));
    assert!(f_p1
        .iter()
        .any(|f| f.id.as_deref() == Some("outbound-proxy-not-in-config")));
    assert!(f_p1
        .iter()
        .any(|f| f.id.as_deref() == Some("outbound-proxy-daemon-unreadable")));

    let shell_http: HashMap<String, String> = [(
        "HTTP_PROXY".to_string(),
        "http://localhost:3128".to_string(),
    )]
    .into_iter()
    .collect();
    let r_info_empty = FakeRunner::new(&[("docker info", Finished::exited(0, "|\n"))]);
    let f_p2 = outbound_proxy_findings(&shell_http, &Settings::parse(""), Some(&r_info_empty));
    assert!(f_p2
        .iter()
        .any(|f| f.id.as_deref() == Some("outbound-proxy-from-shell")));
    assert!(f_p2
        .iter()
        .any(|f| f.id.as_deref() == Some("outbound-proxy-loopback")));
    assert!(f_p2
        .iter()
        .any(|f| f.id.as_deref() == Some("outbound-proxy-daemon-missing")));

    let r_info_ok = FakeRunner::new(&[("docker info", Finished::exited(0, "http://p:3128|\n"))]);
    assert!(daemon_proxy_findings(
        &HashMap::new(),
        &Settings::parse("HTTPS_PROXY=http://p:3128\n"),
        Some(&r_info_ok),
        "npm start"
    )
    .is_empty());

    // 4. services_to_start, published_ports_of, running_services_of, default_is_port_in_use, port_findings
    let compose_cfg = json!({
        "services": {
            "app": {"depends_on": {"postgres": {"condition": "service_healthy"}}},
            "ingress": {
                "depends_on": ["app"],
                "ports": [
                    {"published": "8080", "target": 7849, "host_ip": "0.0.0.0"},
                    {"published": 7848, "target": 7848, "host_ip": "127.0.0.1"}
                ]
            },
            "postgres": {"ports": [{"published": 5400, "target": 5432}]},
            "probe-1": {"network_mode": "host", "environment": {"PORT": "3874"}},
            "extra": {"ports": [{"published": 9999, "target": 9999}]}
        }
    });
    let started = services_to_start(&compose_cfg, Some("ingress"));
    assert!(started.contains(&"ingress".to_string()) && started.contains(&"postgres".to_string()));
    assert!(!started.contains(&"extra".to_string()));
    let all_ports = published_ports_of(&compose_cfg, &services_to_start(&compose_cfg, None));
    assert_eq!(all_ports.len(), 5);

    let (r_svcs, r_ports) = running_services_of(&format!(
        "{}\n{}\n",
        json!({"Service": "ingress", "State": "running", "Publishers": [{"PublishedPort": 8080}]}),
        json!({"Service": "stopped", "State": "exited"})
    ));
    assert_eq!(r_svcs, vec!["ingress"]);
    assert_eq!(r_ports, vec![8080]);

    // Real TCP port probe
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let busy_port = listener.local_addr()?.port();
    assert_eq!(default_is_port_in_use("127.0.0.1", busy_port), Some(true));
    drop(listener);
    assert_eq!(default_is_port_in_use("127.0.0.1", busy_port), Some(false));

    let env = Environment::new(Settings::parse(""), HashMap::new());
    let r_ps = FakeRunner::new(&[
        (
            "docker compose",
            Finished::exited(
                0,
                &json!([{"Service": "ingress", "State": "running", "Publishers": [{"PublishedPort": 8080}]}]).to_string(),
            ),
        ),
        ("docker ps", Finished::exited(0, "other-c1\nother-c2\n")),
    ]);
    let f_busy = port_findings(&r_ps, dir.path(), &env, Some(&compose_cfg), &|_addr, p| {
        Some(p == 7848 || p == 5400)
    });
    assert_eq!(f_busy.len(), 2);
    assert!(f_busy[0]
        .message
        .contains("the containers other-c1 and other-c2"));

    let f_free = port_findings(&r_ps, dir.path(), &env, Some(&compose_cfg), &|_, _| {
        Some(false)
    });
    assert_eq!(f_free[0].id.as_deref(), Some("ports-free"));
    assert!(f_free[0].message.contains("or used by this OneUptime"));

    // 5. Scale tiers
    assert!(critical_queues_left_out("all,-WorkerCritical").contains(&"WorkerCritical"));
    assert!(critical_queues_left_out("Workflow").len() == 4);
    assert!(critical_queues_left_out("critical").is_empty());

    let scale_env = Environment::new(
        Settings::parse(
            "ONEUPTIME_TIERS_ON_OTHER_HOSTS=telemetry-writer,bogus\n\
             DISABLE_QUEUE_WORKERS=true\n\
             WORKER_QUEUES=-WorkerCritical\n\
             TELEMETRY_WRITER_URL=http://telemetry-writer:3402\n\
             DATABASE_HOST=pgbouncer\n",
        ),
        HashMap::new(),
    );
    let scale_cfg = json!({
        "services": {
            "worker": {"deploy": {"replicas": 0}},
            "pgbouncer": {"deploy": {"replicas": 1}}
        }
    });
    let f_start = scale_tier_start_findings(&scale_env, &scale_cfg);
    let s_ids: Vec<&str> = f_start.iter().filter_map(|f| f.id.as_deref()).collect();
    assert!(s_ids.contains(&"scale-tier-unknown"), "{s_ids:?}");
    assert!(s_ids.contains(&"scale-tier-zero-replicas"), "{s_ids:?}");
    assert!(s_ids.contains(&"scale-tier-missing"), "{s_ids:?}");
    assert!(s_ids.contains(&"scale-tiers-ok"), "{s_ids:?}");
    assert!(s_ids.contains(&"scale-tiers-elsewhere"), "{s_ids:?}");

    let r_running = FakeRunner::new(&[("docker ps", Finished::exited(0, "cid-1\n"))]);
    let f_run = scale_tier_running_findings(
        &scale_env,
        "app\npgbouncer\n",
        &[json!({"Service": "worker", "State": "running"})],
        Some(&r_running),
        dir.path(),
    );
    assert!(f_run
        .iter()
        .any(|f| f.id.as_deref() == Some("scale-tier-left-out")));

    let f_not_run = scale_tier_running_findings(&scale_env, "app\n", &[], None, dir.path());
    assert!(f_not_run
        .iter()
        .any(|f| f.id.as_deref() == Some("scale-tier-not-running")));
    Ok(())
}

#[test]
fn settings_names_values_agreement_and_dns_findings_cover_all_branches() -> TestResult {
    let dir = tempfile::tempdir()?;
    assert!(known_setting_names(dir.path(), &Settings::parse("")).is_none());

    fs::write(
        dir.path().join("config.example.env"),
        "HOST=localhost\nONEUPTIME_HTTP_PORT=80\nPROVISION_SSL=false\n",
    )?;
    fs::write(
        dir.path().join("docker-compose.base.yml"),
        "x-settings-by-name:\n  # comment\n  CUSTOM_BASE_VAR:\n    x: 1\nservices:\n  app:\n    environment:\n      A: ${INTERP_VAR:-x}\n",
    )?;
    fs::write(
        dir.path().join("docker-compose.override.yml"),
        "services:\n  app:\n    environment:\n      B: ${OVERRIDE_VAR}\n",
    )?;
    fs::write(
        dir.path().join("docker-compose.rust.yml"),
        "services:\n  app:\n    environment:\n      C: ${SHOULD_IGNORE_RUST_YML}\n",
    )?;
    fs::write(
        dir.path().join("custom.yml"),
        "services:\n  app:\n    environment:\n      D: ${CUSTOM_CF_VAR}\n",
    )?;

    let cfg_settings = Settings::parse("COMPOSE_FILE=custom.yml\nCOMPOSE_PATH_SEPARATOR=;\n");
    let known =
        known_setting_names(dir.path(), &cfg_settings).ok_or("expected known_setting_names")?;
    assert!(known.contains("HOST"));
    assert!(known.contains("CUSTOM_BASE_VAR"));
    assert!(known.contains("INTERP_VAR"));
    assert!(known.contains("OVERRIDE_VAR"));
    assert!(known.contains("CUSTOM_CF_VAR"));
    assert!(!known.contains("SHOULD_IGNORE_RUST_YML"));

    // closest_name: case mismatch, NAME_HINTS, Damerau-Levenshtein transposition, none
    assert_eq!(closest_name("host", &known).as_deref(), Some("HOST"));
    assert_eq!(closest_name("DOMAIN", &known).as_deref(), Some("HOST"));
    assert_eq!(closest_name("HSOT", &known).as_deref(), Some("HOST"));
    assert_eq!(closest_name("COMPLETELY_UNRELATED_XYZ_123", &known), None);

    // setting_name_findings: one-run, no-longer-read, not-passed (platform, internal, probe, runner), unknown with & without suggestion
    let name_settings = Settings::parse(
        "ONEUPTIME_ALLOW_MAJOR_SKIP=true with space\n\
         AIRTABLE_API_KEY=oldkey\n\
         OTEL_EXPORTER_FOO=1\n\
         ENTERPRISE_MARKETPLACE_FOO=1\n\
         PROBE_SOMETHING=1\n\
         ONEUPTIME_RUNNER_FOO=1\n\
         HSOT=example.com\n\
         TOTALLY_BOGUS_SETTING_NAME=1\n\
         COMPOSE_PROJECT_NAME=ou\n",
    );
    let f_names = setting_name_findings(&name_settings, Some(&known));
    let n_ids: Vec<&str> = f_names.iter().filter_map(|f| f.id.as_deref()).collect();
    assert!(n_ids.contains(&"setting-for-one-run"), "{n_ids:?}");
    assert!(n_ids.contains(&"setting-no-longer-read"), "{n_ids:?}");
    assert_eq!(
        n_ids
            .iter()
            .filter(|id| **id == "setting-not-passed")
            .count(),
        4
    );
    assert_eq!(
        n_ids.iter().filter(|id| **id == "setting-unknown").count(),
        2
    );

    // A project's limit in the telemetry queue (#17625): said with a number of one's own, not with the shipped one.
    let of_limit = |limit: &str| {
        let settings = format!("TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT={limit}\n");
        setting_name_findings(&Settings::parse(&settings), Some(&known))
    };
    let own = of_limit("25000");
    assert_eq!(own.len(), 1);
    assert_eq!(own[0].id.as_deref(), Some("setting-no-longer-read"));
    assert!(own[0]
        .message
        .starts_with("TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT in config.env does nothing: Telemetry waits in a buffer on the disk"));
    assert!(of_limit("10000").is_empty());

    // setting_value_findings: invalid boolean, invalid number, respelled enum (debug -> DEBUG)
    let val_settings = Settings::parse(
        "DISABLE_TELEMETRY_INGESTION=notabool\n\
         LOG_LEVEL=debug\n\
         SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY=notanumber\n",
    );
    let f_vals = setting_value_findings(&val_settings, "in config.env", "then run npm start");
    assert!(f_vals
        .iter()
        .any(|f| f.id.as_deref() == Some("invalid-environment-config")));
    assert!(f_vals
        .iter()
        .any(|f| f.id.as_deref() == Some("setting-value-respelled")));

    // setting_agreement_findings: TB/GB/MB/bytes formatting
    let disk_small = DiskInfo {
        device: "/dev/sda1".to_string(),
        total_bytes: 10_000_000_000,
        free_bytes: 5_000_000,
        mount_point: "/var/lib/clickhouse".to_string(),
    };
    let f_agree = setting_agreement_findings(
        &Settings::parse("SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY=2000000000000\n"),
        Some(&disk_small),
    );
    assert_eq!(
        f_agree[0].id.as_deref(),
        Some("session-replay-budget-exceeds-disk")
    );
    assert!(f_agree[0].message.contains("2 TB") && f_agree[0].message.contains("5 MB"));

    // DNS lookup & dns_findings & detected_local_ipv4 & preflight_message_of
    assert_eq!(default_lookup_host("localhost"), DnsLookup::Found);
    assert_eq!(
        default_lookup_host("nonexistent.oneuptime.invalid"),
        DnsLookup::NotFound
    );

    assert!(dns_findings(&Settings::parse(""), &|_| DnsLookup::NotFound).is_empty());
    assert!(dns_findings(&Settings::parse("HOST=localhost\n"), &|_| {
        DnsLookup::NotFound
    })
    .is_empty());
    assert!(dns_findings(&Settings::parse("HOST=10.0.0.1\n"), &|_| {
        DnsLookup::NotFound
    })
    .is_empty());
    assert!(
        dns_findings(&Settings::parse("HOST=app.example.com\n"), &|_| {
            DnsLookup::Found
        })
        .is_empty()
    );
    let f_dns = dns_findings(
        &Settings::parse("HOST=app.example.com\nPROVISION_SSL=true\n"),
        &|_| DnsLookup::NotFound,
    );
    assert_eq!(f_dns[0].id.as_deref(), Some("host-dns-not-found"));
    assert!(f_dns[0].message.contains("Let's Encrypt cannot issue"));

    let _ = detected_local_ipv4();
    let f_with_fix = Finding::warn("id", "msg", "do fix");
    assert_eq!(preflight_message_of(&f_with_fix), "msg do fix");
    let f_no_fix = Finding::ok("id", "ok msg");
    assert_eq!(preflight_message_of(&f_no_fix), "ok msg");
    Ok(())
}
