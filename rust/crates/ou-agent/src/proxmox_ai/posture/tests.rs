//! What the agent says of its cluster (Node's `ProxmoxExecutor.test.ts`: "probePosture").

use super::*;
use crate::proxmox_ai::tests::{
    assert_no_secret, data, page, redirect, refusal, settings, silence, FakeCluster, Reply,
    TestResult, OWN_TOKEN, TOKEN_ID,
};

const NODE_1: &str = "https://192.168.1.10:8006";
const NODE_2: &str = "https://192.168.1.11:8006";
const NODE_3: &str = "https://192.168.1.12:8006";

/// A cluster that answers what the look asks: its version, then how it is.
fn cluster(version: Reply, status: Reply) -> FakeCluster {
    FakeCluster::new(move |request| {
        if request.path == "/api2/json/version" {
            version.clone()
        } else {
            status.clone()
        }
    })
}

fn version_8() -> Reply {
    data(&json!({ "version": "8.2.4", "release": "8.2" }))
}

fn status_of_three() -> Reply {
    data(&json!([
        { "type": "cluster", "id": "cluster", "name": "homelab", "nodes": 3, "quorate": 1 },
        { "type": "node", "id": "node/pve1", "name": "pve1", "online": 1, "local": 1 },
        { "type": "node", "id": "node/pve2", "name": "pve2", "online": 1 },
        { "type": "node", "id": "node/pve3", "name": "pve3", "online": 0 },
    ]))
}

fn detail<'p>(probe: &'p RawProbe, name: &str) -> Option<&'p Value> {
    let found = probe.details.iter().find(|(known, _)| known == name);
    found.map(|(_, value)| value)
}

#[tokio::test]
async fn the_look_says_which_version_answers_and_how_the_cluster_is() -> TestResult {
    let api = cluster(version_8(), status_of_three());
    let probe = look(&settings(&[]), &api.runtime).await;
    let details = [
        ("apiEndpoint", json!(NODE_1)),
        ("tokenId", json!(TOKEN_ID)),
        ("tokenSource", json!("PVE_API_TOKEN_ID")),
        ("agentTokenConfigured", json!(false)),
        ("tlsVerified", json!(false)),
        ("nodes", json!(3)),
        ("onlineNodes", json!(2)),
        ("quorate", json!(true)),
        ("pveClusterName", json!("homelab")),
    ];
    assert_eq!(
        probe,
        RawProbe {
            tool_version: Some("8.2.4".to_string()),
            reachable: true,
            details: named(details.to_vec()),
            ..RawProbe::default()
        }
    );
    // Both calls end before the agent gives the look up.
    let limits: Vec<Duration> = api.requests().iter().map(|sent| sent.timeout).collect();
    assert_eq!(limits, [LOOK_CALL_LIMIT, LOOK_CALL_LIMIT]);

    let own = look(&settings(&OWN_TOKEN), &api.runtime).await;
    let source = json!("ONEUPTIME_AI_PVE_API_TOKEN_ID");
    assert_eq!(detail(&own, "tokenSource"), Some(&source));
    assert_eq!(detail(&own, "agentTokenConfigured"), Some(&json!(true)));
    assert_no_secret(&(probe, own));
    Ok(())
}

#[tokio::test]
async fn a_node_on_its_own_has_no_quorum_and_a_lost_one_is_told() -> TestResult {
    let alone = json!([{ "type": "node", "id": "node/pve", "name": "pve", "online": 1 }]);
    let lost = json!([
        { "type": "cluster", "name": "homelab", "quorate": 0 },
        { "type": "node", "name": "pve1", "online": 1 },
    ]);
    for (status, quorate, name) in [
        (alone, Value::Null, Value::Null),
        (lost, json!(false), json!("homelab")),
    ] {
        let api = cluster(version_8(), data(&status));
        let probe = look(&settings(&[]), &api.runtime).await;
        assert!(probe.reachable);
        assert_eq!(detail(&probe, "nodes"), Some(&json!(1)));
        assert_eq!(detail(&probe, "quorate"), Some(&quorate));
        assert_eq!(detail(&probe, "pveClusterName"), Some(&name));
    }
    Ok(())
}

#[tokio::test]
async fn a_cluster_whose_status_cannot_be_read_is_reached_all_the_same() -> TestResult {
    let refused = "Permission check failed (/, Sys.Audit)";
    let closed = silence(FailureKind::Reset, Some("ECONNRESET"), "socket hang up");
    for (status, why) in [
        (refusal(403, refused), format!("HTTP 403 {refused}")),
        (refusal(500, ""), "HTTP 500".to_string()),
        (closed, "socket hang up".to_string()),
        (
            data(&json!({})),
            "the answer to /cluster/status was not a list".to_string(),
        ),
    ] {
        let api = cluster(version_8(), status);
        let probe = look(&settings(&[]), &api.runtime).await;
        assert!(probe.reachable);
        assert_eq!(probe.tool_version.as_deref(), Some("8.2.4"));
        assert_eq!(detail(&probe, "clusterStatusError"), Some(&json!(why)));
        assert_eq!(detail(&probe, "nodes"), None);
    }
    Ok(())
}

#[tokio::test]
async fn a_cluster_that_is_not_reached_says_why() -> TestResult {
    for (version, why) in [
        (
            refusal(401, "authentication failure"),
            "the Proxmox VE API answered HTTP 401 (authentication failure). The API did not accept the token \"monitoring@pam!oneuptime\"",
        ),
        (
            silence(FailureKind::Connect, Some("ECONNREFUSED"), "connect"),
            "Could not connect to the Proxmox VE API at https://192.168.1.10:8006: nothing is listening there",
        ),
        (
            silence(FailureKind::Timeout, None, "no answer within 6000ms"),
            "The Proxmox VE API at https://192.168.1.10:8006 did not answer GET /version within 6000ms.",
        ),
        (
            silence(FailureKind::Reset, Some("ECONNRESET"), "socket hang up"),
            "The Proxmox VE API at https://192.168.1.10:8006 did not answer GET /version within 6000ms (the connection closed).",
        ),
        (
            page("<html></html>"),
            "The server at https://192.168.1.10:8006 answered /version, but not as the Proxmox VE API does.",
        ),
        (
            redirect("https://sso.example.com/login"),
            "The server at https://192.168.1.10:8006 answered /version with a redirect (HTTP 302).",
        ),
    ] {
        let api = cluster(version, status_of_three());
        let probe = look(&settings(&[]), &api.runtime).await;
        assert!(!probe.reachable && probe.tool_version.is_none(), "{probe:?}");
        let error = probe.reach_error.clone().unwrap_or_default();
        assert!(error.starts_with(why), "{error}");
        assert_eq!(detail(&probe, "tokenId"), Some(&json!(TOKEN_ID)));
        assert_eq!(api.sent().len(), 1);
        assert_no_secret(&probe);
    }
    Ok(())
}

#[tokio::test]
async fn a_setting_that_is_wrong_is_told_and_nothing_is_sent() -> TestResult {
    let api = cluster(version_8(), status_of_three());
    let half = settings(&[("PVE_API_TOKEN_SECRET", "")]);
    let probe = look(&half, &api.runtime).await;
    let error = "PVE_API_TOKEN_ID is set but PVE_API_TOKEN_SECRET is not. Set both in the .env file the AI agent shares with the Proxmox collector (or the agent container's environment): the token id (user@realm!tokenname) and its secret.";
    assert_eq!(
        probe,
        RawProbe {
            reach_error: Some(error.to_string()),
            ..RawProbe::default()
        }
    );
    let nowhere = settings(&[("PVE_CA_FILE", "/nonexistent/pve-root-ca.pem")]);
    let probe = look(&nowhere, &api.runtime).await;
    assert!(!probe.reachable);
    assert!(probe
        .reach_error
        .as_deref()
        .is_some_and(|error| error.starts_with("Could not read PVE_CA_FILE")));
    assert_eq!(detail(&probe, "tlsVerified"), Some(&json!(true)));
    assert_eq!(api.sent(), Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn the_look_names_the_nodes_there_are_and_those_that_were_not_reached() -> TestResult {
    let refused = || silence(FailureKind::Connect, Some("ECONNREFUSED"), "connect");
    let env = settings(&[(
        "PVE_NODES",
        "[192.168.1.10,192.168.1.11,192.168.1.12,bad/node]",
    )]);
    let api = FakeCluster::new(move |request| {
        if request.host == "192.168.1.10" {
            refused()
        } else if request.path.ends_with("/version") {
            version_8()
        } else {
            status_of_three()
        }
    });
    let probe = look(&env, &api.runtime).await;
    assert!(probe.reachable, "{probe:?}");
    for (name, value) in [
        ("apiEndpoint", NODE_2.to_string()),
        ("configuredApiEndpoint", NODE_1.to_string()),
        ("failoverApiEndpoints", format!("{NODE_2}, {NODE_3}")),
        ("unreachableApiEndpoints", NODE_1.to_string()),
        ("ignoredNodes", "bad/node".to_string()),
    ] {
        assert_eq!(detail(&probe, name), Some(&json!(value)), "{name}");
    }
    // How the cluster is was asked of the node that answered.
    assert_eq!(
        api.sent(),
        [
            "GET 192.168.1.10 /api2/json/version",
            "GET 192.168.1.11 /api2/json/version",
            "GET 192.168.1.11 /api2/json/cluster/status",
        ]
    );

    let none = FakeCluster::new(move |_| refused());
    let probe = look(&env, &none.runtime).await;
    assert!(!probe.reachable);
    let error = probe.reach_error.clone().unwrap_or_default();
    let of_any = "Could not connect to the Proxmox VE API of any node. ";
    assert!(error.starts_with(of_any), "{error}");
    let all = json!(format!("{NODE_1}, {NODE_2}, {NODE_3}"));
    assert_eq!(detail(&probe, "unreachableApiEndpoints"), Some(&all));
    assert_eq!(detail(&probe, "apiEndpoint"), Some(&json!(NODE_1)));
    Ok(())
}
