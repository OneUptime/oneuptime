//! Probe-side SQL Server connection opener (enabling machine-identity Microsoft Entra ID tokens
//! and custom probe CAs) before handing the client to [`ou_data_source_reader::engines::sql_server`].

use super::egress::GuardedHttpClient;
use super::*;
use ou_config::EnvSource;
use ou_data_source_reader::entra::{hosts_of_the_machine, EntraClient};
use ou_data_source_reader::sql_server::{self, SqlServerClient, SqlServerTarget};
use ou_http_kit::{AllowlistEntry, Hosts};
use std::sync::Arc;

/// Signs in to `target`, whose server is where `hosts` says, as `application`: with what its
/// connection string holds, or as the machine the probe runs on, since both are the probe's
/// owner's.
pub(crate) async fn open_sql_server(
    target: &SqlServerTarget,
    hosts: &dyn Hosts,
    application: &str,
    trusted_cas: &TrustedCas,
) -> Result<SqlServerClient, String> {
    let env = EnvSource::from_os_pairs(std::env::vars_os());
    let mut policy = default_data_observability_ssrf_policy();
    let own_hosts = hosts_of_the_machine(&env);
    policy.allowlist.extend(
        own_hosts
            .iter()
            .filter_map(|host| AllowlistEntry::parse(host)),
    );
    let transport = GuardedHttpClient::new(trusted_cas, &policy, CONNECT_TIMEOUT);
    let entra = EntraClient::new(Arc::new(transport)).as_this_machine(env);
    sql_server::open(target, hosts, application, &entra).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitors::sql::fakes::{self, script, FakeServer, KnownHosts, TdsPreloginConfig};
    use ou_data_source_reader::engines::sql_server::SqlServerCatalog;
    use ou_data_source_reader::engines::CatalogSession;
    use ou_security_connectors::testing::{answer, field_of, FakeApi};
    use ou_tls::testing::{Certificate, TestError, Wanted, ECDHE_CBC};
    use serde_json::json;

    type TestResult = Result<(), TestError>;

    fn first_login(database: &FakeServer) -> Option<String> {
        database.statements().first().cloned()
    }

    #[tokio::test]
    async fn a_named_instance_is_read_at_the_port_its_server_names() -> TestResult {
        let database = fakes::sql_server(script(vec![])).await?;
        let browser = fakes::sql_server_browser(3, "REPORTS", database.addr.port()).await?;
        let hosts = KnownHosts(vec![("db.example.com", vec![browser, database.addr.ip()])]);
        let trusted = TrustedCas::default();
        let settings = "Database=shop;User Id=reader;Password=x;Encrypt=no";
        let target = SqlServerTarget::read(&format!("Server=db.example.com\\REPORTS;{settings}"))?;
        let client = open_sql_server(&target, &hosts, "app", &trusted).await?;
        let mut catalog = SqlServerCatalog::from_client(client);
        catalog
            .read_aggregate("SELECT 1", &[], None)
            .await
            .map_err(|e| e.into_message())?;
        assert_eq!(
            first_login(&database).as_deref(),
            Some("<connect> user=reader application=app server=db.example.com database=shop")
        );

        let target = SqlServerTarget::read(&format!("Server=db.example.com\\OTHER;{settings}"))?;
        let unknown = open_sql_server(&target, &hosts, "app", &trusted).await;
        assert_eq!(
            unknown.err().as_deref(),
            Some("Port for OTHER not found in db.example.com")
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_server_that_sends_its_client_on_is_followed_once_to_a_host_that_may_be_reached(
    ) -> TestResult {
        let node = fakes::sql_server(script(vec![])).await?;
        let here = || vec![node.addr.ip()];
        let named = |server: &FakeServer| {
            SqlServerTarget::read(&format!(
                "Server=db.example.com,{};Database=shop;User Id=reader;Password=x;Encrypt=no",
                server.addr.port()
            ))
        };
        let (port, trusted) = (node.addr.port(), TrustedCas::default());
        let listener = fakes::sql_server_sending_on("node1.example.com\\SHOP", port).await?;
        let target = named(&listener)?;
        let hosts = KnownHosts(vec![
            ("db.example.com", here()),
            ("node1.example.com", here()),
        ]);
        let client = open_sql_server(&target, &hosts, "app", &trusted).await?;
        let mut catalog = SqlServerCatalog::from_client(client);
        catalog
            .read_aggregate("SELECT 1", &[], None)
            .await
            .map_err(|e| e.into_message())?;
        assert_eq!(
            first_login(&node).as_deref(),
            Some("<connect> user=reader application=app server=node1.example.com database=shop")
        );

        node.received.lock().clear();
        let one_host = KnownHosts(vec![("db.example.com", here())]);
        let refused = open_sql_server(&target, &one_host, "app", &trusted).await;
        assert_eq!(
            refused.err().as_deref(),
            Some("node1.example.com may not be connected to")
        );

        let twice = fakes::sql_server_sending_on("db.example.com", listener.addr.port()).await?;
        let refused = open_sql_server(&named(&twice)?, &hosts, "app", &trusted).await;
        assert!(refused.is_err());
        assert_eq!(first_login(&listener), first_login(&twice));
        assert_eq!(first_login(&node), None);
        Ok(())
    }

    #[tokio::test]
    async fn a_token_of_microsoft_entra_id_goes_over_tls_alone() -> TestResult {
        let own = Certificate::self_signed(Wanted::default())?;
        let speaking = TdsPreloginConfig::Tls(ECDHE_CBC.server(&own, None)?);
        let database = fakes::sql_server_with_prelogin(speaking, script(vec![])).await?;
        let api = FakeApi::new(|_, _| Ok(answer(200, &json!({"access_token": "abc"}))));
        let entra = EntraClient::new(api.clone());
        let hosts = KnownHosts(vec![("db.example.com", vec![database.addr.ip()])]);
        let named = |database: &FakeServer, settings: &str| {
            SqlServerTarget::read(&format!(
                "Server=db.example.com,{};Authentication=ActiveDirectoryServicePrincipal;Client Id=app;Client Secret=s3cret;Tenant Id=tenant;{settings}",
                database.addr.port()
            ))
        };

        let trusting = named(&database, "Encrypt=no;TrustServerCertificate=yes")?;
        sql_server::open(&trusting, &hosts, "app", &entra).await?;
        assert_eq!(
            first_login(&database).as_deref(),
            Some("<connect> user= application=app server=db.example.com database= token=abc")
        );
        let asked = &api.requests()[0];
        assert_eq!(
            asked.url,
            "https://login.microsoftonline.com/tenant/oauth2/v2.0/token"
        );
        assert_eq!(
            field_of(asked, "scope").as_deref(),
            Some("https://database.windows.net/.default")
        );

        // A server that nobody vouches for, and one that speaks no TLS, see no token.
        database.received.lock().clear();
        let checking = named(&database, "")?;
        let unproven = sql_server::open(&checking, &hosts, "app", &entra).await;
        assert!(unproven.is_err());
        let plain = fakes::sql_server(script(vec![])).await?;
        let target = named(&plain, "Encrypt=no;TrustServerCertificate=yes")?;
        let unencrypted = sql_server::open(&target, &hosts, "app", &entra).await;
        assert!(unencrypted.is_err());
        assert_eq!((first_login(&database), first_login(&plain)), (None, None));
        Ok(())
    }

    #[tokio::test]
    async fn a_login_that_is_not_taken_connects_to_nothing() -> TestResult {
        let database = fakes::sql_server(script(vec![])).await?;
        let hosts = KnownHosts(vec![("db.example.com", vec![database.addr.ip()])]);
        for (settings, why) in [
            ("Password=x", "The connection string names no user."),
            (
                "User Id=CORP\\ann;Password=x",
                "OneUptime does not sign in to SQL Server with a Windows account and its password. Use a SQL Server login, or Microsoft Entra ID.",
            ),
        ] {
            let target = SqlServerTarget::read(&format!(
                "Server=db.example.com,{};{settings}",
                database.addr.port()
            ))?;
            let refused = open_sql_server(&target, &hosts, "app", &TrustedCas::default()).await;
            assert_eq!(refused.err().as_deref(), Some(why));
        }
        assert_eq!(first_login(&database), None);
        Ok(())
    }
}
