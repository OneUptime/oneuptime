//! Where OneUptime itself connects to for an Oracle database: every address its connect string
//! names has to be let through.

use ou_domain_platform::data_observability::collection::{
    database_connection_hosts, database_connection_refusal, EgressDatabaseHostGuard,
};
use serde_json::json;

fn saved(connect_string: &str) -> String {
    json!({ "user": "reader", "password": "secret", "connectString": connect_string }).to_string()
}

fn hosts(connect_string: &str) -> Result<Vec<String>, String> {
    database_connection_hosts("oracle", &saved(connect_string))
}

#[test]
fn every_host_an_oracle_connect_string_names_is_asked_for() {
    for (connect_string, named) in [
        ("db1.example.com/ORCL", vec!["db1.example.com"]),
        (
            "tcps://db1.example.com:2484,db2.example.com;db3.example.com:1522/ORCL?expire_time=1",
            vec!["db1.example.com", "db2.example.com", "db3.example.com"],
        ),
        (
            "(DESCRIPTION_LIST=(DESCRIPTION=(ADDRESS=(HOST=db1.example.com)(PORT=1521))(ADDRESS_LIST=(ADDRESS=(HOST=[2001:db8::1]))))(DESCRIPTION=(ADDRESS=(HOST=db3.example.com))(CONNECT_DATA=(SID=ORCL))))",
            vec!["db1.example.com", "2001:db8::1", "db3.example.com"],
        ),
    ] {
        let named = named.into_iter().map(String::from).collect();
        assert_eq!(hosts(connect_string), Ok(named), "{connect_string}");
    }
    for unclear in [
        "(DESCRIPTION=(ADDRESS=(HOST=db1.example.com))(ADDRESS=(PORT=1521)))",
        "(DESCRIPTION=(ADDRESS=(PROTOCOL=IPC)(KEY=ORCL))(CONNECT_DATA=(SID=ORCL)))",
        "db1.example.com,/ORCL",
        "ORCL",
    ] {
        assert!(hosts(unclear).is_err(), "{unclear}");
    }
}

#[test]
fn a_wallet_of_the_machine_that_connects_is_the_probes() {
    for connect_string in [
        "tcps://db1.example.com:2484/ORCL?wallet_location=/opt/wallet",
        "(DESCRIPTION=(ADDRESS=(PROTOCOL=TCPS)(HOST=db1.example.com)(PORT=2484))(SECURITY=(MY_WALLET_DIRECTORY=/opt/wallet)))",
    ] {
        let refused = hosts(connect_string).err().unwrap_or_default();
        assert!(refused.contains("through a probe"), "{refused}");
    }
}

#[tokio::test]
async fn an_oracle_database_with_one_address_that_is_not_let_through_is_refused() {
    let guard = EgressDatabaseHostGuard {
        block_private_addresses: false,
    };
    for connect_string in [
        "10.0.0.5:1521,127.0.0.1:1521/ORCL",
        "10.0.0.5:1521;127.0.0.1:1521/ORCL",
        "10.0.0.5;[::1]/ORCL",
        "tcp://127.0.0.1/ORCL?x=//10.0.0.5/",
        "(DESCRIPTION=(ADDRESS=(HOST=10.0.0.5))(ADDRESS_LIST=(ADDRESS=(HOST=169.254.169.254)(PORT=1521))))",
        "(DESCRIPTION_LIST=(DESCRIPTION=(ADDRESS=(HOST=10.0.0.5)))(DESCRIPTION=(ADDRESS=(HOST=127.0.0.1))))",
    ] {
        let refused = database_connection_refusal(&guard, "oracle", &saved(connect_string)).await;
        let refused = refused.unwrap_or_default();
        assert!(refused.contains("is not allowed"), "{connect_string}: {refused}");
    }
    let open = database_connection_refusal(&guard, "oracle", &saved("10.0.0.5/ORCL")).await;
    assert_eq!(open, None);
}
