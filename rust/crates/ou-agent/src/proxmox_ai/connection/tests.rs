//! What the agent makes of the settings it shares with the collector (Node's
//! `ProxmoxExecutor.test.ts`: "settings" and "resolveProxmoxConnection").

use super::*;
use crate::proxmox_ai::tests::{settings, OWN_TOKEN, TOKEN_ID, TOKEN_SECRET};

fn endpoints(nodes: &[PveNode]) -> Vec<String> {
    nodes.iter().map(PveNode::endpoint).collect()
}

#[test]
fn a_node_is_read_as_the_collector_takes_it_and_as_people_paste_it() {
    for (written, endpoint) in [
        ("192.168.1.10", "https://192.168.1.10:8006"),
        (" pve1.example.com ", "https://pve1.example.com:8006"),
        ("pve_1", "https://pve_1:8006"),
        (
            "https://pve1.example.com:8443/",
            "https://pve1.example.com:8443",
        ),
        (
            "HTTPS://pve1.example.com:8006/api2/json/",
            "https://pve1.example.com:8006",
        ),
        ("[fd00::10]:8006", "https://[fd00::10]:8006"),
        ("[fd00::10]", "https://[fd00::10]:8006"),
        ("fd00::10", "https://[fd00::10]:8006"),
    ] {
        let read = PveConnection::from_env(&settings(&[("PVE_HOST", written)]));
        let read = read.map(|connection| connection.node.endpoint());
        assert_eq!(read, Ok(endpoint.to_string()), "{written}");
    }
}

#[test]
fn what_is_no_nodes_address_is_refused_with_what_to_set() {
    for (written, why) in [
        ("", "PVE_HOST is not set."),
        (
            "[pve1]:8006",
            "has brackets but no IPv6 address inside them.",
        ),
        ("pve 1", "is not a host name or address."),
        ("-pve1", "is not a host name or address."),
        ("pve1/ui", "is not a host name or address."),
        ("https://", "is not a host name or address."),
        (
            "pve1:0",
            "names a port that is not a number from 1 to 65535.",
        ),
        (
            "pve1:99999",
            "names a port that is not a number from 1 to 65535.",
        ),
        (
            "pve1:",
            "names a port that is not a number from 1 to 65535.",
        ),
        (
            "ftp://pve1",
            "is a ftp:// address, but the Proxmox VE API is served over HTTPS only.",
        ),
        (
            "http://pve1",
            "is a http:// address, but the Proxmox VE API is served over HTTPS only.",
        ),
    ] {
        let refused = PveConnection::from_env(&settings(&[("PVE_HOST", written)]));
        let problem = refused.err().unwrap_or_default();
        assert!(problem.contains(why), "{written}: {problem}");
    }
}

#[test]
fn an_address_with_a_login_in_it_is_refused_without_being_shown() {
    let env = settings(&[("PVE_HOST", "http://root:Hunter2Pw@pve1")]);
    let problem = PveConnection::from_env(&env).err().unwrap_or_default();
    assert!(problem.starts_with("PVE_HOST holds an \"@\""), "{problem}");
    assert!(!problem.contains("Hunter2Pw"), "{problem}");
}

#[test]
fn the_port_is_the_one_that_is_set() {
    for (host, port, endpoint) in [
        ("pve1", "", "https://pve1:8006"),
        ("pve1", "8443", "https://pve1:8443"),
        ("pve1:8443", "8443", "https://pve1:8443"),
    ] {
        let read = PveConnection::from_env(&settings(&[("PVE_HOST", host), ("PVE_PORT", port)]));
        let read = read.map(|connection| connection.node.endpoint());
        assert_eq!(read, Ok(endpoint.to_string()), "{host} {port}");
    }
    for (host, port, why) in [
        ("pve1", "eighty", "PVE_PORT=\"eighty\" is not a port (1-65535). Leave it unset for the Proxmox VE default, 8006."),
        ("pve1", "0", "PVE_PORT=\"0\" is not a port (1-65535). Leave it unset for the Proxmox VE default, 8006."),
        ("pve1:8443", "8006", "PVE_HOST=\"pve1:8443\" names port 8443 and PVE_PORT says 8006. Set the port in one of them."),
    ] {
        let refused = PveConnection::from_env(&settings(&[("PVE_HOST", host), ("PVE_PORT", port)]));
        assert_eq!(refused.err().as_deref(), Some(why));
    }
}

#[test]
fn the_agents_own_token_is_used_when_there_is_one_and_never_a_half() -> Result<(), String> {
    let collectors = PveConnection::from_env(&settings(&[]))?.token;
    assert_eq!(
        (collectors.id.as_str(), collectors.id_env),
        (TOKEN_ID, "PVE_API_TOKEN_ID")
    );
    assert!(!collectors.is_agents_own());
    let own = PveConnection::from_env(&settings(&OWN_TOKEN))?.token;
    assert_eq!(own.id, "oneuptime-ai@pve!fixes");
    assert_eq!(own.secret_env, "ONEUPTIME_AI_PVE_API_TOKEN_SECRET");
    assert!(own.is_agents_own());

    let or_neither = ", or neither, to use PVE_API_TOKEN_ID and PVE_API_TOKEN_SECRET.";
    let [own_id, own_secret] = OWN_TOKEN;
    for (more, starts, ends) in [
        (
            own_id,
            "ONEUPTIME_AI_PVE_API_TOKEN_ID is set but ONEUPTIME_AI_PVE_API_TOKEN_SECRET is not.",
            or_neither,
        ),
        (
            own_secret,
            "ONEUPTIME_AI_PVE_API_TOKEN_SECRET is set but ONEUPTIME_AI_PVE_API_TOKEN_ID is not.",
            or_neither,
        ),
        (
            ("PVE_API_TOKEN_ID", ""),
            "PVE_API_TOKEN_SECRET is set but PVE_API_TOKEN_ID is not.",
            "the token id (user@realm!tokenname) and its secret.",
        ),
    ] {
        let refused = PveConnection::from_env(&settings(&[more]));
        let problem = refused.err().unwrap_or_default();
        assert!(problem.starts_with(starts), "{problem}");
        assert!(problem.ends_with(ends), "{problem}");
    }
    let none = settings(&[("PVE_API_TOKEN_ID", ""), ("PVE_API_TOKEN_SECRET", "")]);
    let problem = PveConnection::from_env(&none).err().unwrap_or_default();
    assert!(
        problem.starts_with("No Proxmox VE API token is set."),
        "{problem}"
    );
    Ok(())
}

#[test]
fn a_token_is_checked_before_it_goes_into_a_header_and_never_shown() -> Result<(), String> {
    // The name of a user from another directory can have an "@" of its own.
    for id in [
        "root@pam!ai",
        "john@example.com@oidc!ai",
        "a.b-c@my-realm!t_1",
    ] {
        let read = PveConnection::from_env(&settings(&[("PVE_API_TOKEN_ID", id)]))?;
        assert_eq!(read.token.id, id);
    }
    for id in [
        "root@pam",
        "root!ai",
        "PVEAPIToken=root@pam!ai",
        "root@pam!ai=0b7f2a1e",
        "root@pam!1ai",
        "ro ot@pam!ai",
    ] {
        let refused = PveConnection::from_env(&settings(&[("PVE_API_TOKEN_ID", id)]));
        let problem = refused.err().unwrap_or_default();
        assert!(
            problem.starts_with("PVE_API_TOKEN_ID is not a Proxmox VE API token id."),
            "{id}: {problem}"
        );
    }
    let env = settings(&[("PVE_API_TOKEN_SECRET", "two words")]);
    let problem = PveConnection::from_env(&env).err().unwrap_or_default();
    assert!(
        problem.starts_with("PVE_API_TOKEN_SECRET is not a Proxmox VE API token secret"),
        "{problem}"
    );
    assert!(!problem.contains("two words"), "{problem}");
    let shown = format!("{:?}", PveConnection::from_env(&settings(&[]))?);
    assert!(
        shown.contains(TOKEN_ID) && !shown.contains(TOKEN_SECRET),
        "{shown}"
    );
    Ok(())
}

#[test]
fn the_certificate_is_checked_when_it_is_asked_for_or_there_is_a_ca_file() -> Result<(), String> {
    for (written, is_checked) in [
        ("", false),
        ("false", false),
        ("0", false),
        ("No", false),
        ("OFF", false),
        ("true", true),
        ("1", true),
        ("yes", true),
        // A typing error never turns the check off.
        ("flase", true),
    ] {
        let read = PveConnection::from_env(&settings(&[("PVE_VERIFY_SSL", written)]))?;
        assert_eq!(read.verifies_tls, is_checked, "{written}");
        let with_ca = settings(&[("PVE_VERIFY_SSL", written), ("PVE_CA_FILE", "/ca.pem")]);
        let read = PveConnection::from_env(&with_ca)?;
        assert!(read.verifies_tls, "{written}");
        assert_eq!(read.ca_file.as_deref(), Some("/ca.pem"));
    }
    Ok(())
}

#[test]
fn the_collectors_list_of_nodes_is_read_as_the_collector_reads_it() {
    for (written, port, read) in [
        (
            "[192.168.1.10, 192.168.1.11 ,'pve3.lab',\"pve4:8443\"]",
            8006,
            vec![
                "https://192.168.1.10:8006",
                "https://192.168.1.11:8006",
                "https://pve3.lab:8006",
                "https://pve4:8443",
            ],
        ),
        // Without its brackets too. An entry's own port wins.
        (
            "10.0.0.1,10.0.0.2:9000",
            8443,
            vec!["https://10.0.0.1:8443", "https://10.0.0.2:9000"],
        ),
        (
            "[fd00::1,[fd00::2]:8443]",
            8006,
            vec!["https://[fd00::1]:8006", "https://[fd00::2]:8443"],
        ),
        // Each node once, whatever its case, or a port that repeats the usual one.
        (
            "[pve1,PVE1,pve1:8006,pve1:8443]",
            8006,
            vec!["https://pve1:8006", "https://pve1:8443"],
        ),
        ("", 8006, Vec::new()),
        ("[ ]", 8006, Vec::new()),
    ] {
        let (nodes, ignored) = parse_pve_nodes(written, port);
        assert_eq!(endpoints(&nodes), read, "{written}");
        assert_eq!(ignored, Vec::<String>::new(), "{written}");
    }
}

#[test]
fn what_is_no_node_is_left_out_and_one_with_a_login_is_not_shown() {
    let written = "[pve1,http://pve2,pve 3,root:secret@pve4,pve5/api]";
    let (nodes, ignored) = parse_pve_nodes(written, 8006);
    assert_eq!(endpoints(&nodes), ["https://pve1:8006"]);
    assert_eq!(ignored, ["http://pve2", "pve 3", "entry 4", "pve5/api"]);
}

#[test]
fn the_other_nodes_stay_in_order_on_the_port_that_is_set() -> Result<(), String> {
    let read = PveConnection::from_env(&settings(&[
        ("PVE_PORT", "8443"),
        (
            "PVE_NODES",
            "[192.168.1.11,192.168.1.10,192.168.1.12:9443,bad/node]",
        ),
    ]))?;
    assert_eq!(read.node.endpoint(), "https://192.168.1.10:8443");
    assert_eq!(
        endpoints(&read.other_nodes),
        ["https://192.168.1.11:8443", "https://192.168.1.12:9443"]
    );
    assert_eq!(read.ignored_nodes, ["bad/node"]);
    Ok(())
}

/// The list of the nodes says where the cluster is, too: the collector does with it alone.
#[test]
fn without_a_host_the_first_of_the_nodes_stands_in_for_it() -> Result<(), String> {
    let read = PveConnection::from_env(&settings(&[
        ("PVE_HOST", ""),
        ("PVE_PORT", "8443"),
        ("PVE_NODES", "[pve/1,192.168.1.11,192.168.1.12:9443]"),
    ]))?;
    assert_eq!(read.node.endpoint(), "https://192.168.1.11:8443");
    assert_eq!(endpoints(&read.other_nodes), ["https://192.168.1.12:9443"]);
    assert_eq!(read.ignored_nodes, ["pve/1"]);
    for nodes in ["", "[]", "[pve/1]"] {
        let refused = PveConnection::from_env(&settings(&[("PVE_HOST", ""), ("PVE_NODES", nodes)]));
        let problem = refused.err().unwrap_or_default();
        assert!(problem.starts_with("PVE_HOST is not set."), "{problem}");
    }
    Ok(())
}

/// Every setting but the token is the commands'.
#[test]
fn the_task_log_is_read_with_the_collectors_token_when_there_is_one() -> Result<(), String> {
    let [own_id, own_secret] = OWN_TOKEN;
    for (more, id_env) in [
        (vec![], "PVE_API_TOKEN_ID"),
        (vec![own_id, own_secret], "PVE_API_TOKEN_ID"),
        // Not a half of it: then it reads as a command does.
        (
            vec![own_id, own_secret, ("PVE_API_TOKEN_SECRET", " ")],
            "ONEUPTIME_AI_PVE_API_TOKEN_ID",
        ),
    ] {
        let env = settings(&more);
        let read = PveConnection::for_task_log(&env)?;
        assert_eq!(read.token.id_env, id_env, "{more:?}");
        let commands = PveConnection::from_env(&env)?;
        let token = commands.token.clone();
        assert_eq!(PveConnection { token, ..read }, commands);
    }
    Ok(())
}
