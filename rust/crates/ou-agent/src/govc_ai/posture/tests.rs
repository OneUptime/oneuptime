//! The cases about the look of Node's `GovcExecutor.test.ts`. govc is a script that prints what
//! a test has it print, and writes down how it was started.

use super::*;
use crate::posture::DEFAULT_PROBE_TIMEOUT;
use crate::resource_ai::MAX_POSTURE_STRING_LENGTH;
use crate::test_support::write_script;
use std::error::Error;
use std::{fs, io};

type TestResult = Result<(), Box<dyn Error>>;

const GOVC: &str = r#"#!/bin/sh
dir='@DIR@'
printf '%s\n' "$*" >> "$dir/calls"
cat "$dir/stdout"
cat "$dir/stderr" >&2
[ -f "$dir/hangs" ] && exec sleep 30
exit "$(cat "$dir/code")"
"#;

/// The agent's own user, for fixes.
const FIXES: [(&str, &str); 2] = [
    (
        "ONEUPTIME_AI_VCENTER_USERNAME",
        "oneuptime-ai@vsphere.local",
    ),
    ("ONEUPTIME_AI_VCENTER_PASSWORD", "fix-it-password"),
];

/// What `govc about -json` prints of a vCenter.
fn about_vcenter() -> Value {
    json!({"about": {
        "name": "VMware vCenter Server",
        "fullName": "VMware vCenter Server 8.0.2 build-22385739",
        "vendor": "VMware, Inc.",
        "version": "8.0.2",
        "build": "22385739",
        "osType": "linux-x64",
        "apiType": "VirtualCenter",
        "apiVersion": "8.0.2.0",
        "instanceUuid": "f3c1b0a2-5d2e-4e8e-9a51-7c0b4d9e2a10",
    }})
}

/// What an earlier govc prints of an ESXi host by itself.
fn about_esxi() -> Value {
    json!({"About": {
        "Name": "VMware ESXi",
        "FullName": "VMware ESXi 7.0.3 build-21930508",
        "Version": "7.0.3",
        "Build": "21930508",
        "ApiType": "HostAgent",
        "ApiVersion": "7.0.3.0",
    }})
}

/// The settings of an agent whose collector reads a vCenter, with these on top.
fn env(more: &[(&str, &str)]) -> EnvSource {
    let usual = [
        ("VCENTER_ENDPOINT", "https://vcsa.example.com"),
        ("VCENTER_USERNAME", "monitor@vsphere.local"),
        ("VCENTER_PASSWORD", "read-only-password"),
    ];
    EnvSource::from_pairs(usual.into_iter().chain(more.iter().copied()))
}

/// A vCenter of a test: what govc prints when it asks it.
struct VCenter {
    dir: tempfile::TempDir,
}

impl VCenter {
    fn new() -> io::Result<Self> {
        let dir = tempfile::tempdir()?;
        let script = GOVC.replace("@DIR@", &dir.path().display().to_string());
        write_script(&dir.path().join("govc"), &script)?;
        let vcenter = Self { dir };
        vcenter.says("", "", 0)?;
        Ok(vcenter)
    }

    /// What govc prints from now on, and its exit code.
    fn says(&self, stdout: &str, stderr: &str, code: i32) -> io::Result<()> {
        fs::write(self.dir.path().join("stdout"), stdout)?;
        fs::write(self.dir.path().join("stderr"), stderr)?;
        fs::write(self.dir.path().join("code"), code.to_string())
    }

    fn program(&self) -> String {
        self.dir.path().join("govc").display().to_string()
    }

    /// The command lines govc was started with, in order.
    fn calls(&self) -> Vec<String> {
        let calls = fs::read_to_string(self.dir.path().join("calls")).unwrap_or_default();
        calls.lines().map(str::to_string).collect()
    }

    async fn look(&self, more: &[(&str, &str)]) -> RawProbe {
        look(&env(more), &self.program(), LOOK_LIMIT).await
    }
}

fn details(probe: &RawProbe) -> Value {
    Value::Object(probe.details.iter().cloned().collect())
}

#[tokio::test]
async fn the_look_says_which_vcenter_answers_and_how_the_agent_connects() -> TestResult {
    let vcenter = VCenter::new()?;
    vcenter.says(&about_vcenter().to_string(), "", 0)?;
    let seen = vcenter.look(&[]).await;
    assert!(seen.reachable, "{seen:?}");
    assert_eq!(seen.reach_error, None);
    assert_eq!(
        seen.tool_version.as_deref(),
        Some("VMware vCenter Server 8.0.2 build-22385739")
    );
    assert_eq!(
        details(&seen),
        json!({
            "vcenterHost": "vcsa.example.com",
            "credentialSource": "VCENTER_USERNAME",
            "tlsVerification": "system-ca",
            "datacenter": null,
            "vcenterProduct": "VMware vCenter Server",
            "vcenterVersion": "8.0.2",
            "vcenterBuild": "22385739",
            "vcenterApiType": "VirtualCenter",
            "vcenterApiVersion": "8.0.2.0",
        })
    );
    assert_eq!(vcenter.calls(), ["about -json"]);
    // The login stays in the agent.
    let reported = format!("{seen:?}");
    assert!(!reported.contains("read-only-password") && !reported.contains("monitor@"));

    // An earlier govc, an ESXi host by itself, and the user for fixes.
    vcenter.says(&about_esxi().to_string(), "", 0)?;
    let mut more = FIXES.to_vec();
    more.extend([
        ("VCENTER_INSECURE_SKIP_VERIFY", "true"),
        ("GOVC_DATACENTER", "ha-datacenter"),
    ]);
    let seen = vcenter.look(&more).await;
    let how = details(&seen);
    assert_eq!(
        seen.tool_version.as_deref(),
        Some("VMware ESXi 7.0.3 build-21930508")
    );
    assert_eq!(how["vcenterApiType"], "HostAgent");
    assert_eq!(how["tlsVerification"], "skipped");
    assert_eq!(how["datacenter"], "ha-datacenter");
    assert_eq!(how["credentialSource"], "ONEUPTIME_AI_VCENTER_USERNAME");

    let ca_file = vcenter.dir.path().join("ca.pem").display().to_string();
    fs::write(&ca_file, "-----BEGIN CERTIFICATE-----\n")?;
    let seen = vcenter.look(&[("VCENTER_CA_FILE", ca_file.as_str())]).await;
    assert_eq!(details(&seen)["tlsVerification"], "custom-ca");

    // govc logged in, but answered another thing: vCenter is there, its version is not known.
    vcenter.says("Name: VMware vCenter Server\n", "", 0)?;
    let seen = vcenter.look(&[]).await;
    assert!(seen.reachable);
    assert_eq!(seen.tool_version, None);
    assert_eq!(details(&seen).get("vcenterVersion"), None);
    Ok(())
}

#[tokio::test]
async fn the_look_says_why_the_agent_cannot_reach_vcenter() -> TestResult {
    let vcenter = VCenter::new()?;
    let settings = resolve_govc_settings(&env(&[]));
    for (complaint, failure) in [
        (
            "govc: ServerFaultCode: Cannot complete login due to an incorrect user name or password.\n",
            GovcFailure::Login,
        ),
        (
            "govc: Post \"https://vcsa.example.com/sdk\": tls: failed to verify certificate: x509: certificate signed by unknown authority\n",
            GovcFailure::TlsUntrusted,
        ),
        (
            "govc: dial tcp: lookup vcsa.example.com: no such host\n",
            GovcFailure::Dns,
        ),
        (
            "govc: ServerFaultCode: Permission to perform this operation was denied.\n",
            GovcFailure::Permission,
        ),
    ] {
        vcenter.says("", complaint, 1)?;
        let seen = vcenter.look(&[]).await;
        assert!(!seen.reachable);
        assert_eq!(seen.tool_version, None);
        let reason = failure.advice(&settings, false);
        // The page shows no more of it.
        assert!(reason.len() <= MAX_POSTURE_STRING_LENGTH, "{reason}");
        assert_eq!(seen.reach_error, Some(reason), "{complaint}");
        assert_eq!(details(&seen)["vcenterHost"], "vcsa.example.com");
    }

    // Nobody has advice for these: govc's own reason, with its secrets masked.
    let secret = "govc: unexpected answer token=abcdef0123456789abcdef";
    let masked = redact_output(AiResourceType::VMwareVCenter, "govc", secret);
    assert!(!masked.contains("abcdef0123456789"), "{masked}");
    for (complaint, code, reason) in [
        (
            secret,
            1,
            format!("govc about failed (exit code 1): {masked}"),
        ),
        ("", 2, "govc about failed (exit code 2).".to_string()),
    ] {
        vcenter.says("", complaint, code)?;
        assert_eq!(vcenter.look(&[]).await.reach_error, Some(reason));
    }

    fs::write(vcenter.dir.path().join("hangs"), "")?;
    let seen = look(&env(&[]), &vcenter.program(), Duration::from_millis(300)).await;
    assert_eq!(
        seen.reach_error.as_deref(),
        Some("vCenter did not answer within 300ms: check VCENTER_ENDPOINT (https://vcsa.example.com/sdk) and the network to it (TCP 443).")
    );
    // It ends before the agent gives a look up.
    assert!(LOOK_LIMIT < DEFAULT_PROBE_TIMEOUT);

    // Without an address nothing is started.
    let asked = vcenter.calls().len();
    let seen = vcenter.look(&[("VCENTER_ENDPOINT", "")]).await;
    let reason = seen.reach_error.unwrap_or_default();
    assert!(
        reason.starts_with("VCENTER_ENDPOINT is not set. "),
        "{reason}"
    );
    assert_eq!(vcenter.calls().len(), asked);

    let seen = look(&env(&[]), "/nonexistent/govc", LOOK_LIMIT).await;
    assert_eq!(
        seen.reach_error.as_deref(),
        Some("govc is not installed here (/nonexistent/govc was not found).")
    );
    Ok(())
}

#[test]
fn what_vcenter_says_of_itself_is_read_from_every_govc() {
    let read = |about: Value| About::read(&about.to_string());
    let vcenter = read(about_vcenter()).unwrap_or_default();
    assert_eq!(vcenter.api_type.as_deref(), Some("VirtualCenter"));
    assert_eq!(vcenter.api_version.as_deref(), Some("8.0.2.0"));
    let esxi = read(about_esxi()).unwrap_or_default();
    assert_eq!(esxi.name.as_deref(), Some("VMware ESXi"));
    // Not wrapped in `about`.
    let bare = read(json!({"Version": "8.0.3", "Build": "1"})).unwrap_or_default();
    assert_eq!(bare.version_shown().as_deref(), Some("8.0.3 build-1"));
    for other in ["not json", "[]", "{}", r#"{"about": {"version": 8}}"#] {
        assert_eq!(About::read(other), None, "{other}");
    }
    let long = read(json!({"about": {"fullName": "x".repeat(1_000)}}));
    let long = long.and_then(|about| about.full_name).unwrap_or_default();
    assert_eq!(long.len(), MAX_FACT_LENGTH);

    // The full name, or what there is of name, version and build.
    let mut facts = vcenter;
    facts.full_name = None;
    let shown = "VMware vCenter Server 8.0.2 build-22385739";
    assert_eq!(facts.version_shown().as_deref(), Some(shown));
    (facts.name, facts.build) = (None, None);
    assert_eq!(facts.version_shown().as_deref(), Some("8.0.2"));
    facts.version = None;
    assert_eq!(facts.version_shown(), None);
}
