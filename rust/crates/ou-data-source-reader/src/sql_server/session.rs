//! A session on the SQL Server that a connection string names.

use super::instance::{instance_port, server_and_instance};
use super::target::{Place, SignIn, SqlServerTarget};
use crate::entra::{EntraClient, PUBLIC_AUTHORITY};
use ou_http_kit::{connect_to_one_of, AnswerSize, CountedAnswers, Hosts};
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;
use tiberius::{AuthMethod, Client, Config, EncryptionLevel};
use tokio::net::TcpStream;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt as _};

/// How long it may take to connect and sign in. A token of Microsoft Entra ID comes before it.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

const NO_USER: &str = "The connection string names no user.";

/// A signed-in session, whose answers are counted.
pub type SqlServerClient = Client<Compat<CountedAnswers<TcpStream>>>;

/// Why there is no session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoSession {
    /// The server is nowhere to be reached.
    Unreached(String),
    /// It took the connection, and no session came of it.
    Refused(String),
}

impl NoSession {
    pub fn into_message(self) -> String {
        match self {
            Self::Unreached(why) | Self::Refused(why) => why,
        }
    }
}

/// Signs in to `target`, as `application`. `hosts` says where its server is, and where another
/// one is that this server sends its client on to. `entra` gives the token of a string that signs
/// in with one.
///
/// # Errors
///
/// Why there is no session, without the string's credentials.
pub async fn open(
    target: &SqlServerTarget,
    hosts: &dyn Hosts,
    application: &str,
    entra: &EntraClient,
) -> Result<SqlServerClient, String> {
    let sign_in = sign_in(target, entra).await?;
    let connect = async {
        let host = target.host.as_str();
        let named = target.port().unwrap_or_default();
        let addresses = hosts.addresses(host, named).await?;
        let port = match &target.place {
            Place::Port(port) => *port,
            Place::Instance(instance) => instance_port(host, instance, &addresses).await?,
        };
        let config = settings(target, application, sign_in);
        let size = AnswerSize::of_an_answer();
        sign_in_at(config, (host, port, addresses), hosts, &size)
            .await
            .map_err(NoSession::into_message)
    };
    tokio::time::timeout(CONNECT_TIMEOUT, connect)
        .await
        .unwrap_or_else(|_| Err("Connecting timed out.".to_string()))
}

/// Signs in as `config` says to the server at a host, a port and one of the host's addresses, and
/// where that server sends its client on to another one, to that one: once, and where `hosts` says
/// that it is. The answers are counted in `size`. The caller bounds the time.
///
/// # Errors
///
/// Why there is no session.
pub async fn sign_in_at(
    mut config: Config,
    (host, mut port, mut addresses): (&str, u16, Vec<IpAddr>),
    hosts: &dyn Hosts,
    size: &AnswerSize,
) -> Result<SqlServerClient, NoSession> {
    config.host(host);
    let mut is_sent_on = false;
    loop {
        config.port(port);
        let at = |address: &IpAddr| SocketAddr::new(*address, port);
        let addresses_and_port: Vec<SocketAddr> = addresses.iter().map(at).collect();
        let connection = connect_to_one_of(&addresses_and_port)
            .await
            .map_err(|error| NoSession::Unreached(error.to_string()))?;
        let connection = CountedAnswers::new(connection, size.clone());
        let error = match Client::connect(config.clone(), connection.compat_write()).await {
            Ok(client) => return Ok(client),
            Err(error) => error,
        };
        let Some((host, onward)) = sent_on_to(&error).filter(|_| !is_sent_on) else {
            return Err(NoSession::Refused(error.to_string()));
        };
        addresses = hosts
            .addresses(&host, onward)
            .await
            .map_err(NoSession::Unreached)?;
        config.host(host);
        port = onward;
        is_sent_on = true;
    }
}

/// Where the server that answered a sign-in with `error` sends its client on to, if it does: a
/// host, without the instance it may name, and a port.
pub fn sent_on_to(error: &tiberius::error::Error) -> Option<(String, u16)> {
    let tiberius::error::Error::Routing { host, port } = error else {
        return None;
    };
    let (host, _) = server_and_instance(host);
    Some((host.to_string(), *port))
}

fn settings(target: &SqlServerTarget, application: &str, sign_in: AuthMethod) -> Config {
    let mut config = Config::new();
    if let Some(database) = &target.database {
        config.database(database);
    }
    config.application_name(application);
    config.readonly(true);
    // A token goes nowhere in the clear.
    if target.is_encrypted || matches!(sign_in, AuthMethod::AADToken(_)) {
        config.encryption(EncryptionLevel::Required);
        if target.trusts_certificate {
            config.trust_cert();
        }
    } else {
        config.encryption(EncryptionLevel::NotSupported);
        config.trust_cert();
    }
    config.authentication(sign_in);
    config
}

/// How a session signs in, with the token it takes.
async fn sign_in(target: &SqlServerTarget, entra: &EntraClient) -> Result<AuthMethod, String> {
    let (authority, scope) = of_the_cloud(&target.host);
    let token = match &target.sign_in {
        SignIn::Login { user, .. } if user.is_empty() => return Err(NO_USER.to_string()),
        SignIn::Login { user, password } => return Ok(AuthMethod::sql_server(user, password)),
        SignIn::Refused(why) => return Err((*why).to_string()),
        SignIn::Token(token) => return Ok(AuthMethod::aad_token(token)),
        SignIn::Entra(credential) => entra.token(credential, authority, scope).await,
        SignIn::Machine { client_id } => {
            let client_id = client_id.as_deref();
            entra
                .token_of_the_machine(client_id, authority, scope)
                .await
        }
    };
    let token = token.map_err(|error| error.into_message())?;
    Ok(AuthMethod::aad_token(token.value))
}

/// Where the cloud of the server at `host` signs people in, and what their token is for.
fn of_the_cloud(host: &str) -> (&'static str, &'static str) {
    let host = host.to_ascii_lowercase();
    if host.ends_with(".usgovcloudapi.net") {
        (
            "login.microsoftonline.us",
            "https://database.usgovcloudapi.net/.default",
        )
    } else if host.ends_with(".chinacloudapi.cn") {
        (
            "login.chinacloudapi.cn",
            "https://database.chinacloudapi.cn/.default",
        )
    } else {
        (PUBLIC_AUTHORITY, "https://database.windows.net/.default")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_is_asked_for_in_the_cloud_of_the_server() {
        for (host, authority, scope) in [
            (
                "shop.database.windows.net",
                "login.microsoftonline.com",
                "https://database.windows.net/.default",
            ),
            (
                "shop.database.usgovcloudapi.net",
                "login.microsoftonline.us",
                "https://database.usgovcloudapi.net/.default",
            ),
            (
                "Shop.Database.ChinaCloudApi.cn",
                "login.chinacloudapi.cn",
                "https://database.chinacloudapi.cn/.default",
            ),
            // A server of one's own that takes tokens takes those of the public cloud.
            (
                "sql.example.com",
                "login.microsoftonline.com",
                "https://database.windows.net/.default",
            ),
        ] {
            assert_eq!(of_the_cloud(host), (authority, scope), "{host}");
        }
    }
}
