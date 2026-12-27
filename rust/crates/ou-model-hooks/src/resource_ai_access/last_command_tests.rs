//! The cases of Node's `KubectlJobRunner.test.ts` and `ResourceCommandJobRunner.test.ts` for
//! `isAccessFailure`.

use super::*;

const CLUSTER: CommandPlace = CommandPlace::Cluster(Uuid::nil());
const DOCKER_HOST: CommandPlace = CommandPlace::Resource(AiResourceType::DockerHost, Uuid::nil());

/// What an agent sends of a program that exited 1: what it wrote of its errors in a section of
/// the output, and the last line of it again as the error.
fn ran_and_failed(place: CommandPlace, program: &str, line: &str) -> bool {
    EndedCommand {
        status: "Failed",
        exit_code: Some(1),
        output: &format!("[stdout]\n\n[stderr]\n{line}\n"),
        error_message: &format!("Exit code 1: {line}"),
        program,
    }
    .failed_by_access(place)
}

#[test]
fn a_command_that_did_not_run_was_failed_by_the_access() {
    let failed = |error_message| EndedCommand {
        status: "Failed",
        error_message,
        ..EndedCommand::default()
    };
    for ended in [
        failed("Refused by the Runner: --kubeconfig is not allowed."),
        failed("kubectl is not installed on this Runner."),
        failed("Could not prepare the Kubernetes credential: EACCES"),
        failed("Killed (timeout 30000ms)"),
        EndedCommand {
            exit_code: Some(137),
            ..failed("Killed (timeout 30000ms)")
        },
        // Nobody took it, or nothing came back.
        EndedCommand {
            status: "TimedOut",
            ..EndedCommand::default()
        },
        EndedCommand {
            status: "TimedOut",
            output: "x",
            ..EndedCommand::default()
        },
    ] {
        assert!(ended.failed_by_access(CLUSTER), "{ended:?}");
        assert!(ended.failed_by_access(DOCKER_HOST), "{ended:?}");
    }
    // Somebody took it back: that says nothing of the access.
    let taken_back = EndedCommand {
        status: "Cancelled",
        ..EndedCommand::default()
    };
    assert!(!taken_back.failed_by_access(CLUSTER));
}

#[test]
fn kubectl_had_no_access_when_the_api_server_was_not_reached_or_let_nobody_in() {
    for line in [
        r#"Error from server (Forbidden): pods is forbidden: User "system:serviceaccount:oneuptime:ai-runner" cannot list resource "pods" in API group "" in the namespace "web""#,
        "error: You must be logged in to the server (Unauthorized)",
        "Unable to connect to the server: dial tcp 10.96.0.1:443: i/o timeout",
        "The connection to the server 10.96.0.1:443 was refused - did you specify the right host or port?",
        "Unable to connect to the server: x509: certificate signed by unknown authority",
        r#"E0923 10:00:00.123456      12 memcache.go:265] couldn't get current server API group list: Get "https://10.96.0.1:443/api?timeout=32s": dial tcp 10.96.0.1:443: connect: connection refused"#,
    ] {
        assert!(ran_and_failed(CLUSTER, "", line), "{line}");
    }
}

#[test]
fn an_error_behind_the_api_server_or_of_the_command_is_not_about_the_access() {
    for line in [
        r#"Error from server: Get "https://10.0.1.23:10250/containerLogs/web/web-7d9f/web?tailLines=100": dial tcp 10.0.1.23:10250: connect: connection refused"#,
        r#"Error from server: Get "https://10.0.1.23:10250/containerLogs/web/web-7d9f/web?tailLines=100": dial tcp 10.0.1.23:10250: i/o timeout"#,
        "Error from server: error dialing backend: dial tcp 10.0.1.23:10250: connect: no route to host",
        r#"Error from server: Get "https://10.0.1.23:10250/containerLogs/a/b/c": x509: certificate has expired or is not yet valid"#,
        r#"Error from server: conversion webhook for example.com/v1, Kind=Foo failed: Post "https://foo-webhook.foo.svc:443/convert": dial tcp 10.96.1.2:443: connect: connection refused"#,
        "Error from server (Forbidden): Forbidden (user=kube-apiserver, verb=get, resource=nodes, subresource=proxy) ( pods/log web-7d9f)",
        r#"error: unable to upgrade connection: container not found ("web")"#,
        "error: error upgrading connection: error dialing backend: dial tcp 10.0.1.23:10250: connect: connection refused",
        r#"Error from server (NotFound): pods "web-7d9f-abc" not found"#,
        r#"Error from server (BadRequest): container "web" in pod "web-1" is waiting to start: ContainerCreating"#,
        "Error from server (ServiceUnavailable): the server is currently unable to handle the request (get pods.metrics.k8s.io)",
        r#"Error from server (Forbidden): admission webhook "validate.kyverno.svc" denied the request: image tag latest is not allowed"#,
        r#"Error from server (Forbidden): pods "web-1" is forbidden: violates PodSecurity "restricted:latest": allowPrivilegeEscalation != false"#,
        r#"Error from server (Forbidden): pods "web-1" is forbidden: exceeded quota: compute, requested: cpu=2, used: cpu=8, limited: cpu=8"#,
        r#"error: the server doesn't have a resource type "deploymnt""#,
        "error: unknown flag: --tial",
        r#"error: unable to parse requirement: invalid label key "app==""#,
    ] {
        assert!(!ran_and_failed(CLUSTER, "", line), "{line}");
    }
}

#[test]
fn each_line_of_the_errors_is_read_by_itself_and_what_was_read_is_not() {
    let kubectl = |output, error_message| {
        EndedCommand {
            status: "Failed",
            exit_code: Some(1),
            output,
            error_message,
            program: "",
        }
        .failed_by_access(CLUSTER)
    };
    assert!(!kubectl(
        "[stdout]\n\n[stderr]\nError from server: Get \"https://10.0.1.23:10250/containerLogs/web/web-1/web\": dial tcp 10.0.1.23:10250: connect: connection refused\nhint: check the node web-1 runs on\n",
        "Exit code 1: hint: check the node web-1 runs on"
    ));
    assert!(kubectl(
        "[stdout]\n\n[stderr]\nW0923 10:00:00.000000 1 loader.go:222] Config not found\nUnable to connect to the server: dial tcp 10.96.0.1:443: i/o timeout\n",
        "Exit code 1: hint: see above"
    ));
    // What it wrote of its errors was not kept: its last line was.
    assert!(kubectl(
        "",
        "Exit code 1: Unable to connect to the server: dial tcp 10.96.0.1:443: i/o timeout"
    ));
    assert!(!kubectl(
        "",
        "Exit code 1: Error from server: Get \"https://10.0.1.23:10250/containerLogs/web/web-1/web\": dial tcp 10.0.1.23:10250: i/o timeout"
    ));
    // A pod's log says "connection refused" all the time.
    assert!(!kubectl(
        "[stdout]\n2026-09-22T10:00:00Z dial tcp 10.0.0.9:5432: connection refused\n[stderr]\nerror: container web is not valid for pod web-1",
        "Exit code 1: error: container web is not valid for pod web-1"
    ));
    let succeeded = EndedCommand {
        status: "Succeeded",
        exit_code: Some(0),
        output: "[stdout]\n\n[stderr]\nWarning: Unable to connect to the server",
        ..EndedCommand::default()
    };
    assert!(!succeeded.failed_by_access(CLUSTER));
}

#[test]
fn a_program_had_no_access_in_its_own_words_or_in_those_of_any() {
    for (program, line) in [
        (
            "docker",
            "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?",
        ),
        ("docker", "Error response from daemon: This node is not a swarm manager."),
        (
            "govc",
            "govc: ServerFaultCode: Cannot complete login due to an incorrect user name or password.",
        ),
        (
            "ceph",
            "[errno 13] RADOS permission denied (error connecting to the cluster)",
        ),
        ("ceph", "monclient(hunting): authenticate timed out after 300"),
        ("db", "password authentication failed for user \"oneuptime\""),
        ("db", "NOAUTH Authentication required."),
        ("govc", "govc: NotAuthenticated"),
        ("pvesh", "Permission check failed (/vms/100, VM.PowerMgmt)"),
        ("systemctl", "Failed to connect to bus: No such file or directory"),
        ("journalctl", "nsenter: cannot open /proc/1/ns/mnt: No such file or directory"),
        ("pvesh", "connect ECONNREFUSED 10.0.0.5:8006"),
        ("pvesh", "596 Connection timed out"),
        (
            "cloud",
            "AWS refused ecs:UpdateService (HTTP 403 AccessDenied): User is not allowed. Add ecs:UpdateService to the agent's write role.",
        ),
        (
            "cloud",
            "Azure refused Microsoft.Web/sites/restart/action (HTTP 401). Azure did not accept the token of the agent's managed identity.",
        ),
        (
            "cloud",
            "Google Cloud refused run.services.update (HTTP 403 PERMISSION_DENIED)",
        ),
    ] {
        assert!(ran_and_failed(DOCKER_HOST, program, line), "{line}");
    }
    for (program, line) in [
        ("docker", "Error response from daemon: No such container: webb"),
        ("pvesh", "no such VM ('1596')"),
        (
            "cloud",
            "AWS refused ec2:StartInstances (HTTP 400 IncorrectInstanceState): The instance is not in a state from which it can be started.",
        ),
        // Another program's words.
        ("systemctl", "This node is not a swarm manager."),
        ("docker", "NOAUTH Authentication required."),
        ("kubectl", "Failed to connect to bus: No such file or directory"),
    ] {
        assert!(!ran_and_failed(DOCKER_HOST, program, line), "{line}");
    }
    let of_a_host = |output| {
        EndedCommand {
            status: "Failed",
            exit_code: Some(3),
            output,
            ..EndedCommand::default()
        }
        .failed_by_access(DOCKER_HOST)
    };
    assert!(!of_a_host("[stdout]\n● nginx.service - inactive (dead)"));
    assert!(!of_a_host(
        "[stdout]\nupstream: connection refused\n[stderr]\nexit 1"
    ));
}

#[test]
fn the_exit_code_an_agent_writes_first_is_no_part_of_what_was_said() {
    for (line, said) in [
        ("Exit code 1: not found", "not found"),
        ("Exit code -9:\tgone", "gone"),
        ("Exit code ?: no answer", "no answer"),
        ("Exit code 3", ""),
        ("Exit code of the job: 3", "Exit code of the job: 3"),
        ("not found", "not found"),
    ] {
        assert_eq!(without_exit_code(line), said, "{line}");
    }
}
