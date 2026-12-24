//! The cases about failures of Node's `GovcExecutor.test.ts`, and the messages that the README
//! promises.

use super::*;
use crate::govc_ai::{execute, resolve_govc_settings, start_warnings};
use crate::resource_ai::{
    evaluate_resource_argv, GuardedCommand, PrepareGuard, ResourceAiConfig,
    ResourceCommandExecutionResult,
};
use crate::test_support::{code_in_readme, is_quoted_from, write_script};
use ou_config::EnvSource;
use ou_resource_policy::AiResourceType;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const READ: &str = "govc vm.info /DC/vm/web-01";
const CHANGE: &str = "govc vm.power -on /DC/vm/web-01";
const UNTRUSTED: &str = "govc: Post \"https://vcsa.example.com/sdk\": tls: failed to verify certificate: x509: certificate signed by unknown authority";

fn settings(more: &[(&str, &str)]) -> EnvSource {
    let vcenter = [
        ("VCENTER_ENDPOINT", "vcsa.example.com"),
        ("VCENTER_USERNAME", "reader@vsphere.local"),
        ("VCENTER_PASSWORD", "read-pass"),
    ];
    let given = |name: &str| more.iter().any(|(given, _)| *given == name);
    let rest = vcenter.iter().filter(|(name, _)| !given(name));
    EnvSource::from_pairs(rest.chain(more).copied())
}

fn guarded(command: &str) -> GuardedCommand {
    let argv: Vec<String> = command.split(' ').map(str::to_string).collect();
    let policy = evaluate_resource_argv(AiResourceType::VMwareVCenter, &argv);
    GuardedCommand {
        resource_type: AiResourceType::VMwareVCenter,
        program: "govc".to_string(),
        args: argv.get(1..).unwrap_or_default().to_vec(),
        argv,
        tier: policy.tier,
        display_command: policy.display_command.clone(),
        policy,
        timeout_in_ms: 20_000,
    }
}

/// What is reported of `command`, when govc does what `script` says and has `limit` for it.
async fn run(
    command: &str,
    script: &str,
    limit: Duration,
    env: &EnvSource,
) -> Result<ResourceCommandExecutionResult, std::io::Error> {
    let dir = tempfile::tempdir()?;
    let govc = dir.path().join("govc");
    write_script(&govc, &format!("#!/bin/sh\n{script}\n"))?;
    Ok(execute(env, &guarded(command), &govc.to_string_lossy(), limit).await)
}

/// What is reported of `command`, when govc fails with `complaint`.
async fn failed(
    command: &str,
    complaint: &str,
    exit_code: i32,
    env: &EnvSource,
) -> Result<ResourceCommandExecutionResult, std::io::Error> {
    let script = format!("cat >&2 <<'END'\n{complaint}\nEND\nexit {exit_code}");
    run(command, &script, Duration::from_secs(20), env).await
}

#[tokio::test]
async fn a_command_that_failed_says_what_to_change() -> TestResult {
    let login = "vCenter rejected the agent's login: check VCENTER_USERNAME (the full principal, such as oneuptime@vsphere.local) and VCENTER_PASSWORD, and that the account is not locked.";
    let not_trusted = "The agent does not trust vCenter's TLS certificate: set VCENTER_CA_FILE to a mounted file with vCenter's CA (its VMCA root), or VCENTER_INSECURE_SKIP_VERIFY=true on a private network.";
    let post = "govc: Post \"https://vcsa.example.com/sdk\":";
    let fault = "govc: ServerFaultCode:";
    for (command, complaint, advice) in [
        (READ, format!("{fault} Cannot complete login due to an incorrect user name or password."), login),
        (READ, UNTRUSTED.to_string(), not_trusted),
        (READ, format!("{post} tls: failed to verify certificate: x509: cannot validate certificate for 10.0.0.5 because it doesn't contain any IP SANs"), "vCenter's TLS certificate does not name the host in VCENTER_ENDPOINT: use the host name the certificate was issued to."),
        (READ, format!("{post} tls: failed to verify certificate: x509: certificate has expired or is not yet valid"), "vCenter's TLS certificate has expired or is not valid yet: renew it in vCenter (Certificate Management)."),
        (READ, format!("{post} dial tcp: lookup vcsa.example.com on 127.0.0.11:53: no such host"), "The agent cannot resolve vcsa.example.com (VCENTER_ENDPOINT): check the name and the DNS the agent's container uses."),
        (READ, format!("{post} dial tcp 10.0.0.5:443: connect: connection refused"), "Nothing accepts connections at https://vcsa.example.com/sdk: check the host and port in VCENTER_ENDPOINT and that vCenter is running."),
        (READ, format!("{post} dial tcp 10.0.0.5:443: i/o timeout"), "The agent cannot reach vCenter at https://vcsa.example.com/sdk: check the network and firewall between them (TCP 443)."),
        (CHANGE, format!("{fault} Permission to perform this operation was denied."), "The vCenter user in VCENTER_USERNAME may not make this change: give the user in ONEUPTIME_AI_VCENTER_USERNAME a role with VirtualMachine.Interact.PowerOn, PowerOff and Reset (Host.Config.Maintenance for maintenance mode, Resource.HotMigrate for vm.migrate) on these objects, then restart the agent."),
        (READ, format!("{fault} Permission to perform this operation was denied."), "The vCenter user in VCENTER_USERNAME cannot see this object: grant it the Read-Only role on the top-level vCenter object with \"Propagate to children\"."),
        (READ, "govc: default datacenter resolves to multiple instances, please specify".to_string(), "This vCenter has more than one datacenter: add -dc DATACENTER to the command (or set GOVC_DATACENTER on the agent), or name objects by their full inventory path."),
        (READ, "govc: path 'web-01' resolves to multiple vms".to_string(), "The name matches more than one object: name it by its full inventory path (/DATACENTER/vm/FOLDER/NAME), as govc find or govc ls prints it."),
        (READ, "govc: vm 'web-99' not found".to_string(), "No object has that name: find it with govc find . -name NAME or govc ls /DATACENTER/vm, and use the exact name or path."),
        (CHANGE, format!("{fault} Cannot complete operation because VMware Tools is not running in this virtual machine."), "vm.power -r and -s need VMware Tools running in the guest (see govc vm.info); without it, only -reset or -off restart or stop the VM."),
        (CHANGE, format!("{fault} The attempted operation cannot be performed in the current state (Powered on)."), "The object is not in a state that allows this (it is already in that power state, or another task is changing it): check govc vm.info and govc tasks."),
    ] {
        let result = failed(command, &complaint, 1, &settings(&[])).await?;
        // As it is reported, with what reads like a credential masked.
        let reported = result.stderr.trim_end();
        let stop = if reported.ends_with('.') { "" } else { "." };
        let error = format!("Exit code 1: {reported}{stop} {advice}");
        assert_eq!(result.error, Some(error));
        assert_eq!((result.success, result.exit_code), (false, 1));
    }

    // With a CA file of the operator's, and with a login of the agent's own.
    let ca = tempfile::NamedTempFile::new()?;
    let ca_file = ca.path().to_string_lossy().into_owned();
    let env = settings(&[("VCENTER_CA_FILE", &ca_file)]);
    let error = failed(READ, UNTRUSTED, 1, &env).await?.error;
    let error = error.unwrap_or_default();
    let advice = format!(" The CA file in VCENTER_CA_FILE ({ca_file}) does not include the CA that signed vCenter's TLS certificate: add vCenter's VMCA root certificate to it.");
    assert!(error.ends_with(&advice), "{error}");
    let env = settings(&[
        ("ONEUPTIME_AI_VCENTER_USERNAME", "fixer@vsphere.local"),
        ("ONEUPTIME_AI_VCENTER_PASSWORD", "fix-pass"),
    ]);
    let refused =
        "govc: ServerFaultCode: Cannot complete login due to an incorrect user name or password.";
    let error = failed(READ, refused, 1, &env).await?.error;
    let error = error.unwrap_or_default();
    assert!(error.contains("check ONEUPTIME_AI_VCENTER_USERNAME (the full principal, such as oneuptime@vsphere.local) and ONEUPTIME_AI_VCENTER_PASSWORD,"), "{error}");
    Ok(())
}

#[tokio::test]
async fn a_failure_with_nothing_to_add_is_told_as_govc_told_it() -> TestResult {
    let env = settings(&[]);
    let result = failed(READ, "govc: something unexpected", 2, &env).await?;
    let error = result.error.as_deref();
    assert_eq!(error, Some("Exit code 2: govc: something unexpected"));
    // Nothing that govc prints is in the message with its credentials.
    let result = failed(READ, "govc: bad request password=hunter2", 1, &env).await?;
    let error = result.error.unwrap_or_default();
    assert!(
        error.starts_with("Exit code 1: govc: bad request"),
        "{error}"
    );
    assert!(!error.contains("hunter2"), "{error}");
    assert!(!result.stderr.contains("hunter2"), "{}", result.stderr);
    Ok(())
}

#[test]
fn a_complaint_is_known_by_what_it_says() {
    use GovcFailure as Failure;
    for (complaint, expected) in [
        ("", None),
        ("govc: bye", None),
        (
            "govc: ServerFaultCode: The session is not authenticated.",
            Some(Failure::Login),
        ),
        (
            "govc: ServerFaultCode: NotAuthenticated",
            Some(Failure::Login),
        ),
        ("govc: InvalidLogin", Some(Failure::Login)),
        (
            "x509: certificate is valid for vcsa.local, not vcsa.example.com",
            Some(Failure::TlsName),
        ),
        (
            "x509: certificate is not valid for any names, but wanted to match vcsa",
            Some(Failure::TlsName),
        ),
        ("x509: certificate has expired", Some(Failure::TlsExpired)),
        (UNTRUSTED, Some(Failure::TlsUntrusted)),
        (
            "lookup vcsa: Temporary failure in name resolution",
            Some(Failure::Dns),
        ),
        (
            "dial tcp 10.0.0.5:443: connect: no route to host",
            Some(Failure::Network),
        ),
        ("net/http: TLS handshake timeout", Some(Failure::Network)),
        ("govc: NoPermission", Some(Failure::Permission)),
        (
            "govc: path '/DC*' resolves to multiple datacenters",
            Some(Failure::Datacenter),
        ),
        // A folder may be called like that.
        (
            "govc: path '/Datacenter/vm/web-*' resolves to multiple vms",
            Some(Failure::Ambiguous),
        ),
        ("govc: ToolsUnavailable", Some(Failure::Tools)),
        ("govc: TaskInProgress", Some(Failure::State)),
        ("govc: InvalidPowerState", Some(Failure::State)),
        ("govc: host 'esx-9' not found", Some(Failure::NotFound)),
    ] {
        assert_eq!(GovcFailure::of(complaint), expected, "{complaint}");
    }
}

#[tokio::test]
async fn only_a_reading_that_heard_nothing_says_that_vcenter_is_out_of_reach() -> TestResult {
    let env = settings(&[]);
    let (silent, talking) = ("sleep 30", "echo 'Powering on...'; sleep 30");
    let limit = Duration::from_millis(300);
    let (nothing, something, change, begun) = tokio::join!(
        run(READ, silent, limit, &env),
        run(READ, talking, limit, &env),
        run(CHANGE, silent, limit, &env),
        run(CHANGE, talking, limit, &env),
    );
    let unreachable = "Killed (timeout 300ms): govc produced no output at all, so vCenter at https://vcsa.example.com/sdk is probably unreachable from this agent (check VCENTER_ENDPOINT and the network between them on TCP 443).";
    let goes_on = "Killed (timeout 300ms). The change may already have reached vCenter, which carries it out as a task that can still complete: check govc tasks and the object's state before running it again.";
    for (result, printed, error) in [
        (nothing?, "", unreachable),
        (something?, "Powering on...\n", "Killed (timeout 300ms)"),
        (change?, "", goes_on),
        (begun?, "Powering on...\n", goes_on),
    ] {
        assert_eq!(result.error.as_deref(), Some(error));
        assert_eq!(result.stdout, printed);
        assert_eq!((result.success, result.exit_code), (false, -1));
    }
    Ok(())
}

fn warnings(more: &[(&str, &str)]) -> Vec<String> {
    let env = settings(more);
    let config = ResourceAiConfig::from_env(&env, Some(AiResourceType::VMwareVCenter));
    start_warnings(&config, &env)
}

#[test]
fn a_setting_that_does_something_else_than_it_seems_to_is_warned_about() {
    const WRITES: (&str, &str) = ("ONEUPTIME_AI_ALLOW_WRITES", "true");
    assert_eq!(
        warnings(&[("VCENTER_ENDPOINT", "https://admin:secret@vcsa.example.com")]),
        ["VCENTER_ENDPOINT contains a user name or password. The VMware AI agent ignores them and logs in with VCENTER_USERNAME / VCENTER_PASSWORD; remove them from VCENTER_ENDPOINT."]
    );
    for (endpoint, host) in [
        ("https://10.0.0.5", "10.0.0.5"),
        ("[fd00::1]:8443", "fd00::1"),
    ] {
        let address = ("VCENTER_ENDPOINT", endpoint);
        assert_eq!(
            warnings(&[address, WRITES]),
            [format!("VCENTER_ENDPOINT reaches vCenter by its IP address ({host}), so the VMware AI agent cannot tell which VM is the vCenter appliance and does not protect it on its own. Put the appliance's VM name in ONEUPTIME_AI_PROTECTED_TARGETS, unless it is there already.")]
        );
        // An agent that changes nothing has nothing to leave alone.
        assert!(warnings(&[address]).is_empty(), "{endpoint}");
    }
    let protecting = |entry| warnings(&[("ONEUPTIME_AI_PROTECTED_TARGETS", entry), WRITES]);
    assert_eq!(
        protecting("db-*,/DC/vm/infra/*"),
        ["ONEUPTIME_AI_PROTECTED_TARGETS entry \"/DC/vm/infra/*\" is read by the object's own name, its last path segment \"*\", because vCenter reaches one VM by many paths. So it protects every VM and host, and no fix will run. Name the VMs to protect (or a name glob such as db-*) instead."]
    );
    for entry in ["*", "db-*", "/DC/vm/infra/db-*", ""] {
        assert!(protecting(entry).is_empty(), "{entry}");
    }
}

/// Whoever finds a message in the README's table looks for the words of the agent.
#[test]
fn the_readme_quotes_what_the_agent_says() -> TestResult {
    let refused = |more: &[(&str, &str)]| {
        let config =
            ResourceAiConfig::from_env(&settings(more), Some(AiResourceType::VMwareVCenter));
        let command = guarded(CHANGE).policy;
        let protected = &config.protected_targets;
        PrepareGuard::describe_write_refusal(
            &config,
            &command,
            protected,
            AiResourceType::VMwareVCenter,
        )
    };
    let writes = ("ONEUPTIME_AI_ALLOW_WRITES", "true");
    let read_only = refused(&[]).ok_or("a change was let through")?;
    let protected = refused(&[writes, ("ONEUPTIME_AI_PROTECTED_TARGETS", "web-*")]);
    let protected = protected.ok_or("a change was let through")?;
    let of = |more: &[(&str, &str)]| resolve_govc_settings(&settings(more));
    let usual = of(&[]);
    let mut said = vec![read_only, protected];
    said.extend(of(&[("VCENTER_ENDPOINT", "http://vcsa.example.com")]).problems);
    for (failure, is_change) in [
        (GovcFailure::Login, false),
        (GovcFailure::TlsUntrusted, false),
        (GovcFailure::Permission, true),
        (GovcFailure::Datacenter, false),
    ] {
        said.push(failure.advice(&usual, is_change));
    }
    for is_change in [false, true] {
        let limit = Duration::from_secs(60);
        said.push(describe_time_limit(&usual, limit, is_change, false));
    }
    let quoted = code_in_readme("VMwareAgent", "| What you see |", 1)?;
    assert!(!quoted.is_empty());
    for quote in &quoted {
        let is_said = said.iter().any(|text| is_quoted_from(quote, text));
        assert!(is_said, "the agent never says: {quote}");
    }
    Ok(())
}
