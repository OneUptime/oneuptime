//! What the agent says of a refusal, of an answer that is not the API's, and of none (Node's
//! `ProxmoxExecutor.test.ts`: "HTTP errors" and "no answer").

use super::*;
use crate::proxmox_ai::tests::{
    answer, assert_no_secret, ca_file, page, redirect, refusal, settings, silence, FakeCluster,
    Reply, TestResult, OWN_TOKEN, START, TOKEN_ID,
};
use crate::resource_ai::MAX_RESOURCE_OUTPUT_BYTES;

const VERSION: &str = "pvesh get /version";

/// What `command` comes to when the API replies this way.
async fn replied(
    reply: Reply,
    more: &[(&str, &str)],
    command: &str,
) -> Result<ResourceCommandExecutionResult, String> {
    let api = FakeCluster::new(move |_| reply.clone());
    let outcome = api.run(&settings(more), command).await?;
    assert!(!outcome.success, "{outcome:?}");
    assert_no_secret(&outcome);
    Ok(outcome)
}

/// A refusal, as a command that ran and failed.
fn failed(stderr: &str, error: &str) -> ResourceCommandExecutionResult {
    ResourceCommandExecutionResult {
        success: false,
        exit_code: 1,
        stdout: String::new(),
        stderr: stderr.to_string(),
        truncated: false,
        error: Some(format!("Exit code 1: {error}")),
    }
}

#[tokio::test]
async fn a_permission_that_is_missing_is_named_with_where_to_grant_it() -> TestResult {
    let reason = "Permission check failed (/vms/101, VM.PowerMgmt)";
    let outcome = replied(refusal(403, reason), &[], START).await?;
    let stderr = format!("HTTP 403 {reason}");
    let error = format!("the Proxmox VE API answered HTTP 403 ({reason}). The token \"{TOKEN_ID}\" (PVE_API_TOKEN_ID) lacks the permission for this call: it typically needs VM.PowerMgmt on /vms/101 (the PVEVMUser role has it). Grant it under Datacenter → Permissions (to the token itself when it has privilege separation). The collector's token is meant to stay read-only (PVEAuditor): give the AI agent a token of its own with this privilege in ONEUPTIME_AI_PVE_API_TOKEN_ID and ONEUPTIME_AI_PVE_API_TOKEN_SECRET.");
    assert_eq!(outcome, failed(&stderr, &error));
    // One of the agent's own needs no other.
    let reason = "Permission check failed (/nodes/pve1, Sys.Modify)";
    let restart = "pvesh create /nodes/pve1/services/pveproxy/restart";
    let outcome = replied(refusal(403, reason), &OWN_TOKEN, restart).await?;
    let error = outcome.error.unwrap_or_default();
    assert!(error.contains("The token \"oneuptime-ai@pve!fixes\" (ONEUPTIME_AI_PVE_API_TOKEN_ID) lacks the permission for this call: it typically needs Sys.Modify on /nodes/pve1"), "{error}");
    assert!(!error.contains("a token of its own"), "{error}");
    Ok(())
}

#[tokio::test]
async fn a_refusal_carries_the_reason_of_the_api_and_what_to_do() -> TestResult {
    for (status, reason, command, advice) in [
        (401, "authentication failure", VERSION, " The API did not accept the token \"monitoring@pam!oneuptime\" (PVE_API_TOKEN_ID): check the token id (user@realm!tokenname) and its secret (PVE_API_TOKEN_SECRET), and that the token still exists and has not expired. Once it is accepted, this call typically needs Sys.Audit on the path it reads (the PVEAuditor role on / has it)."),
        (404, "No such file", "pvesh get /nodes/pve1/qemu/101/config", " This Proxmox VE version may not have /nodes/pve1/qemu/101/config, or the node, guest or task it names does not exist."),
        (500, "VM 101 already running", START, ""),
        (501, "Method 'GET /nodes/pve1/journal' not implemented", "pvesh get /nodes/pve1/journal --lastentries 5", " This Proxmox VE version may not have /nodes/pve1/journal, or the node, guest or task it names does not exist."),
        (595, "Connection refused", "pvesh get /nodes/pve3/status", " The node the agent talks to (192.168.1.10) could not reach the node this call is for: that node may be offline or cut off from the cluster network."),
        (596, "Broken pipe", "pvesh get /nodes/pve3/status", " The node the agent talks to (192.168.1.10) could not reach the node this call is for: that node may be offline or cut off from the cluster network."),
    ] {
        let outcome = replied(refusal(status, reason), &[], command).await?;
        let error = format!("the Proxmox VE API answered HTTP {status} ({reason}).{advice}");
        assert_eq!(outcome, failed(&format!("HTTP {status} {reason}"), &error));
    }
    // One without a reason.
    let outcome = replied(refusal(500, ""), &[], VERSION).await?;
    let error = "the Proxmox VE API answered HTTP 500.";
    assert_eq!(outcome, failed("HTTP 500", error));
    Ok(())
}

#[tokio::test]
async fn what_the_api_has_against_single_parameters_is_told() -> TestResult {
    let body =
        "{\"data\":null,\"errors\":{\"timeout\":\"value must have a maximum value of 3600\"}}";
    let reply = answer(400, "Parameter verification failed.", body);
    let outcome = replied(reply, &[], &format!("{START} --timeout 30")).await?;
    let said = "Parameter verification failed.: timeout: value must have a maximum value of 3600";
    let error = format!("the Proxmox VE API answered HTTP 400 ({said}).");
    assert_eq!(outcome, failed(&format!("HTTP 400 {said}"), &error));
    Ok(())
}

#[tokio::test]
async fn a_secret_in_the_status_line_or_in_a_redirect_is_not_told() -> TestResult {
    let reply = refusal(500, "storage error: password=Sup3rS3cret!");
    let outcome = replied(reply, &[], "pvesh get /storage").await?;
    assert!(!format!("{outcome:?}").contains("Sup3rS3cret"));
    let reply = redirect("https://admin:Sup3rS3cret@sso.example.com/login");
    let outcome = replied(reply, &[], VERSION).await?;
    assert!(!format!("{outcome:?}").contains("Sup3rS3cret"));
    assert!(outcome
        .error
        .is_some_and(|error| error.contains("sso.example.com")));
    Ok(())
}

#[tokio::test]
async fn a_redirect_is_not_followed_and_the_command_never_ran() -> TestResult {
    let reply = redirect("https://sso.example.com/login");
    let outcome = replied(reply, &[], VERSION).await?;
    assert_eq!(outcome, never_ran("The server at https://192.168.1.10:8006 answered GET /version with a redirect (HTTP 302 to https://sso.example.com/login), which the agent never follows. Point PVE_HOST (and PVE_PORT) at a Proxmox VE node's API itself, not at a proxy or a login page.".to_string()));
    Ok(())
}

#[tokio::test]
async fn a_page_of_another_server_is_no_answer_of_the_api() -> TestResult {
    let outcome = replied(page("<html>Welcome</html>"), &[], VERSION).await?;
    let error = "the server at https://192.168.1.10:8006 answered, but not as the Proxmox VE API does (its answer is not JSON). Check that PVE_HOST and PVE_PORT point at a Proxmox VE node's API (port 8006 by default).";
    let stderr = "HTTP 200: the answer is not the Proxmox VE API's JSON (text/html)";
    assert_eq!(
        outcome,
        ResourceCommandExecutionResult {
            stdout: "<html>Welcome</html>".to_string(),
            ..failed(stderr, error)
        }
    );
    // JSON that is no envelope is none of the API's either.
    let outcome = replied(answer(200, "OK", "[1]"), &[], VERSION).await?;
    let stderr = "HTTP 200: the answer is not the Proxmox VE API's JSON";
    assert_eq!(
        (outcome.stdout, outcome.stderr),
        ("[1]".to_string(), stderr.to_string())
    );
    Ok(())
}

#[test]
fn a_long_page_is_cut_at_a_line() {
    let line = "x".repeat(MAX_RESOURCE_OUTPUT_BYTES);
    let short = format!("{line}\n{line}");
    assert!(limited(&short) == short);
    let cut = limited(&format!("{line}\n{line}\n{line}\n{line}"));
    let shown = format!("{line}\n{line}\n{line}\n... [the rest of the answer is not shown]");
    assert!(cut == shown, "{} bytes", cut.len());
}

#[tokio::test]
async fn no_connection_never_ran_and_names_the_setting_to_look_at() -> TestResult {
    let refused = silence(FailureKind::Connect, Some("ECONNREFUSED"), "connect");
    let outcome = replied(refused, &[("PVE_HOST", "localhost")], VERSION).await?;
    assert_eq!(outcome, never_ran("Could not connect to the Proxmox VE API at https://localhost:8006: nothing is listening there (connection refused). Check PVE_HOST (any node of the cluster) and PVE_PORT (8006 by default), and that the agent's network reaches it. PVE_HOST is \"localhost\", which inside the agent's container is the container itself: set it to a node's address.".to_string()));
    let connect = FailureKind::Connect;
    for (reply, why) in [
        (
            silence(connect, Some("ENOTFOUND"), "getaddrinfo"),
            "the name \"192.168.1.10\" does not resolve (ENOTFOUND)",
        ),
        (
            silence(connect, Some("EAI_AGAIN"), "getaddrinfo"),
            "the name \"192.168.1.10\" does not resolve (EAI_AGAIN)",
        ),
        (
            silence(connect, Some("EHOSTUNREACH"), "connect"),
            "there is no route to it (EHOSTUNREACH)",
        ),
        (
            silence(
                FailureKind::ConnectTimeout,
                None,
                "no connection within 30000ms",
            ),
            "no connection within 30000ms",
        ),
        (
            silence(connect, Some("EADDRNOTAVAIL"), "odd failure"),
            "odd failure (EADDRNOTAVAIL)",
        ),
    ] {
        let outcome = replied(reply, &[], VERSION).await?;
        assert_eq!(outcome, never_ran(format!("Could not connect to the Proxmox VE API at https://192.168.1.10:8006: {why}. Check PVE_HOST (any node of the cluster) and PVE_PORT (8006 by default), and that the agent's network reaches it.")));
    }
    Ok(())
}

#[tokio::test]
async fn a_certificate_that_is_not_trusted_never_ran_and_names_what_to_set() -> TestResult {
    let ca = ca_file()?;
    let path = ca.path().display().to_string();
    let handshake = "The TLS handshake with the Proxmox VE API at https://192.168.1.10:8006 failed";
    let untrusted = || {
        silence(
            FailureKind::Tls,
            Some("UNABLE_TO_VERIFY_LEAF_SIGNATURE"),
            "unable to verify the first certificate",
        )
    };
    let not_verified =
        " (UNABLE_TO_VERIFY_LEAF_SIGNATURE): unable to verify the first certificate.";
    for (more, advice) in [
        // The compose file turns the check off for the collector's exporter alone.
        (
            vec![("PVE_CA_FILE", path.as_str()), ("PVE_VERIFY_SSL", "false")],
            format!("The API's certificate does not chain to PVE_CA_FILE=\"{path}\": mount the cluster's own CA certificate (/etc/pve/pve-root-ca.pem on any node) there, or remove PVE_CA_FILE and set PVE_VERIFY_SSL=false to skip verification."),
        ),
        (
            vec![("PVE_VERIFY_SSL", "true")],
            "Proxmox VE ships a self-signed certificate: set PVE_CA_FILE to the cluster's CA certificate (/etc/pve/pve-root-ca.pem on any node, mounted into the agent), or set PVE_VERIFY_SSL=false to skip verification (the collector's default).".to_string(),
        ),
        (
            Vec::new(),
            "Proxmox VE ships a self-signed certificate: set PVE_CA_FILE to the cluster's CA certificate (/etc/pve/pve-root-ca.pem on any node, mounted into the agent), or set PVE_VERIFY_SSL=false to skip verification (the collector's default).".to_string(),
        ),
        (
            vec![("PVE_VERIFY_SSL", "false")],
            "Check that PVE_PORT is the API's HTTPS port (8006 by default).".to_string(),
        ),
    ] {
        let outcome = replied(untrusted(), &more, VERSION).await?;
        assert_eq!(
            outcome,
            never_ran(format!("{handshake}{not_verified} {advice}"))
        );
    }
    // The cluster's CA signs a node's certificate for that node's own names.
    let other_name = silence(
        FailureKind::Tls,
        Some("ERR_TLS_CERT_ALTNAME_INVALID"),
        "the certificate's altnames do not list the name it is checked against",
    );
    let outcome = replied(other_name, &[("PVE_CA_FILE", path.as_str())], VERSION).await?;
    let error = outcome.error.unwrap_or_default();
    assert!(error.contains("Name the node in PVE_HOST and PVE_NODES by an address its certificate lists (pvenode cert info shows them on the node)"), "{error}");
    Ok(())
}

#[tokio::test]
async fn a_call_that_was_sent_and_not_answered_may_have_been_carried_out() -> TestResult {
    let endpoint = "https://192.168.1.10:8006";
    let what = "POST /nodes/pve1/qemu/101/status/start";
    let advice = format!("\"{START}\" may still have been carried out: read the guest's or service's state (or the node's tasks) before trying it again.");
    let late = silence(FailureKind::Timeout, None, "no answer within 30000ms");
    let closed = silence(FailureKind::Reset, Some("ECONNRESET"), "socket hang up");
    for (reply, command, said) in [
        (late, START, format!("Killed (timeout 30000ms): the Proxmox VE API at {endpoint} did not answer {what} in time. {advice}")),
        (closed.clone(), START, format!("The connection to the Proxmox VE API at {endpoint} closed before it answered {what} (ECONNRESET). {advice}")),
        // A read changes nothing.
        (closed, VERSION, format!("The connection to the Proxmox VE API at {endpoint} closed before it answered GET /version (ECONNRESET).")),
    ] {
        let outcome = replied(reply, &[], command).await?;
        // Without an exit code, and with output: it does not read as if it had never run.
        let expected = ResourceCommandExecutionResult {
            stderr: said.clone(),
            ..never_ran(said)
        };
        assert_eq!(outcome, expected);
    }
    Ok(())
}

#[test]
fn each_call_names_the_privilege_it_usually_needs() {
    let get = ProxmoxApiMethod::Get;
    let post = ProxmoxApiMethod::Post;
    for (method, path, privilege) in [
        (
            post,
            "/nodes/pve1/lxc/200/status/reboot",
            "VM.PowerMgmt on /vms/200",
        ),
        (
            post,
            "/nodes/pve1/qemu/101/migrate",
            "VM.Migrate on /vms/101 (the PVEVMAdmin role",
        ),
        (
            post,
            "/nodes/pve2/services/pvestatd/restart",
            "Sys.Modify on /nodes/pve2",
        ),
        (
            get,
            "/nodes/pve1/syslog",
            "Sys.Syslog on /nodes/pve1 (the PVEAuditor role does not have it",
        ),
        (get, "/nodes/pve1/journal", "Sys.Syslog on /nodes/pve1"),
        (
            get,
            "/nodes/pve1/qemu/101/agent/get-osinfo",
            "VM.GuestAgent.Audit on /vms/101",
        ),
        (get, "/nodes/pve1/qemu/101/config", "VM.Audit on /vms/101"),
        (get, "/nodes/pve1/qemu", "Sys.Audit"),
        (get, "/storage", "Datastore.Audit"),
        (get, "/nodes/pve1/storage/local/status", "Datastore.Audit"),
        (get, "/pools", "Pool.Audit"),
        (get, "/nodes/pve1/apt/update", "Sys.Modify on /nodes/pve1"),
        (get, "/cluster/status", "Sys.Audit"),
    ] {
        let said = describe_required_privilege(&ProxmoxApiRequest {
            method,
            path: path.to_string(),
            params: Vec::new(),
            output_format: None,
        });
        assert!(said.starts_with(privilege), "{path}: {said}");
    }
}
