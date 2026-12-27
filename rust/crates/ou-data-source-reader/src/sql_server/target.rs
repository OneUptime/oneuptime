//! Where a SQL Server connection string leads, and how it signs in. A string is read in each form
//! a person has one: a URL (`mssql://user:password@host:1433/database`), JDBC's
//! (`jdbc:sqlserver://host:1433;databaseName=...;user=...`) and ADO.NET's
//! (`Server=...;Database=...;User Id=...;Password=...`).

use super::instance::server_and_instance;
use crate::entra::{EntraCredential, AS_THE_MACHINE};
use crate::settings::{without_spaces, Settings, ADO_NET_QUOTES, JDBC_QUOTES};
use url::Url;

const DEFAULT_PORT: u16 = 1433;

/// The schemes of a URL and of JDBC's form. Any other string is ADO.NET's.
const SCHEMES: [&str; 4] = [
    "jdbc:sqlserver://",
    "jdbc:mssql://",
    "sqlserver://",
    "mssql://",
];

const NO_SERVER: &str = "The connection string names no server.";
const NOT_A_PORT: &str = "The connection string's port is not a number from 1 to 65535.";
const NOT_OVER_TCP: &str = "OneUptime connects to SQL Server over TCP, not over a named pipe or shared memory. Name the server by its host.";

const WINDOWS_ACCOUNT: &str = "OneUptime does not sign in to SQL Server with a Windows account and its password. Use a SQL Server login, or Microsoft Entra ID.";
const AS_THE_PROCESS: &str = "OneUptime does not sign in to SQL Server with Integrated Security. Use a SQL Server login, or Microsoft Entra ID.";
const ASKS_A_PERSON: &str = "This way to sign in asks a person, and nobody is there when OneUptime connects. Use a SQL Server login, or Microsoft Entra ID with a user and password, a service principal's secret or an access token.";
const NO_CLIENT: &str = "Active Directory Password needs an app registration to sign the user in through: add its Client Id to the connection string.";
const NO_TENANT: &str = "A service principal signs in with its Client Id, its Client Secret and the Tenant Id of its directory: add what is missing to the connection string.";

/// Where a connection string leads, and how it signs in.
#[derive(Clone, PartialEq, Eq)]
pub struct SqlServerTarget {
    /// The server, without the name of an instance on it.
    pub host: String,
    /// Where on the server the database answers.
    pub place: Place,
    /// The database to open; the login's own when none is named.
    pub database: Option<String>,
    pub(super) is_encrypted: bool,
    pub(super) trusts_certificate: bool,
    pub(super) sign_in: SignIn,
}

/// Where on its server a database answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// At this TCP port.
    Port(u16),
    /// At the port of this named instance, which the server says.
    Instance(String),
}

/// How a connection string signs in.
#[derive(Clone, PartialEq, Eq)]
pub(super) enum SignIn {
    /// A login of SQL Server's own.
    Login { user: String, password: String },
    /// An access token of Microsoft Entra ID, as the string holds it.
    Token(String),
    /// A token that Microsoft Entra ID gives for these.
    Entra(EntraCredential),
    /// A token of the machine that connects: of its managed identity, or of this app's.
    Machine { client_id: Option<String> },
    /// A way OneUptime does not take, and what to do instead.
    Refused(&'static str),
}

impl std::fmt::Debug for SqlServerTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqlServerTarget")
            .field("host", &self.host)
            .field("place", &self.place)
            .field("database", &self.database)
            .finish_non_exhaustive()
    }
}

impl SqlServerTarget {
    /// Reads a connection string.
    ///
    /// # Errors
    ///
    /// Why it leads nowhere, without what it holds.
    pub fn read(connection_string: &str) -> Result<Self, String> {
        let text = connection_string.trim();
        let lower = text.to_ascii_lowercase();
        let scheme = SCHEMES.iter().find(|scheme| lower.starts_with(*scheme));
        let (server, settings) = match scheme.map(|scheme| &text[scheme.len()..]) {
            Some(rest) => match rest.split_once(';').unwrap_or((rest, "")) {
                // JDBC's form has a server alone before its settings.
                (server, _) if server.contains(['@', '/', '?']) => read_url(rest)?,
                (server, options) => (server.to_string(), Settings::read(options, JDBC_QUOTES)),
            },
            None => {
                let settings = Settings::read(text, ADO_NET_QUOTES);
                let named = ["server", "datasource", "address", "addr", "networkaddress"];
                (settings.first(&named).unwrap_or_default(), settings)
            }
        };
        let (host, port, instance) = read_server(&server)?;
        if host.is_empty() {
            return Err(NO_SERVER.to_string());
        }
        // A port that is named is the instance's own: nothing is left to ask the server for.
        let place = match (port, instance.or_else(|| settings.first(&["instancename"]))) {
            (Some(port), _) => Place::Port(port),
            (None, Some(instance)) => Place::Instance(instance),
            (None, None) => Place::Port(DEFAULT_PORT),
        };
        Ok(Self {
            host,
            place,
            database: settings.first(&["database", "initialcatalog", "databasename"]),
            is_encrypted: !settings.says("encrypt", &["false", "no", "0", "off", "optional"]),
            trusts_certificate: settings
                .says("trustservercertificate", &["true", "yes", "1", "on"]),
            sign_in: SignIn::of(&settings),
        })
    }

    /// The port the database answers at, unless the server is asked for it.
    pub fn port(&self) -> Option<u16> {
        match self.place {
            Place::Port(port) => Some(port),
            Place::Instance(_) => None,
        }
    }

    /// Why OneUptime's own servers do not sign in as the string says, where they do not.
    pub fn refusal(&self) -> Option<&'static str> {
        match self.sign_in {
            SignIn::Refused(why) => Some(why),
            SignIn::Machine { .. } => Some(AS_THE_MACHINE),
            _ => None,
        }
    }
}

impl SignIn {
    fn of(settings: &Settings) -> Self {
        let user = settings.first(&["userid", "uid", "user", "username"]);
        let password = settings.first(&["password", "pwd"]).unwrap_or_default();
        let client_id = settings.first(&["clientid"]);
        let secret = settings.first(&["clientsecret"]);
        let tenant = settings.first(&["tenantid"]);
        let app = |client_id: Option<String>, secret: Option<String>| match (
            tenant.clone(),
            client_id,
            secret,
        ) {
            (Some(tenant), Some(client_id), Some(secret)) => {
                Self::Entra(EntraCredential::app(&tenant, &client_id, &secret))
            }
            _ => Self::Refused(NO_TENANT),
        };
        let way = settings.first(&["authentication"]).unwrap_or_default();
        match without_spaces(&way).as_str() {
            "activedirectorypassword" => match client_id {
                Some(client_id) => Self::Entra(EntraCredential::person(
                    tenant.as_deref(),
                    &client_id,
                    &user.unwrap_or_default(),
                    &password,
                )),
                None => Self::Refused(NO_CLIENT),
            },
            "activedirectoryserviceprincipal" => app(
                client_id.or(user),
                secret.or(Some(password).filter(|password| !password.is_empty())),
            ),
            "activedirectoryintegrated" => match settings.first(&["token"]) {
                Some(token) => Self::Token(token),
                None if client_id.is_some() && secret.is_some() => app(client_id, secret),
                None => Self::Machine { client_id },
            },
            "activedirectorydefault"
            | "activedirectorymanagedidentity"
            | "activedirectorymsi"
            | "activedirectoryworkloadidentity" => Self::Machine {
                client_id: client_id.or(user),
            },
            "activedirectoryinteractive" | "activedirectorydevicecodeflow" => {
                Self::Refused(ASKS_A_PERSON)
            }
            "ntlm" => Self::Refused(WINDOWS_ACCOUNT),
            _ => match user {
                // A login of SQL Server's own never has a backslash.
                Some(user) if user.contains('\\') => Self::Refused(WINDOWS_ACCOUNT),
                Some(user) => Self::Login { user, password },
                None if settings.says("integratedsecurity", &["true", "yes", "sspi"])
                    || settings.says("trusted_connection", &["true", "yes", "sspi"]) =>
                {
                    Self::Refused(AS_THE_PROCESS)
                }
                None => Self::Login {
                    user: String::new(),
                    password,
                },
            },
        }
    }
}

/// The server a URL names, and its settings: those of its query, and what stands before and after
/// its host. `rest` follows the scheme.
fn read_url(rest: &str) -> Result<(String, Settings), String> {
    let url = Url::parse(&format!("mssql://{rest}"))
        .map_err(|_| "The connection string is not a URL.".to_string())?;
    let mut settings = Settings::default();
    for (name, value) in url.query_pairs() {
        settings.set(&name, value.into_owned());
    }
    let decoded = |text: &str| {
        percent_encoding::percent_decode_str(text)
            .decode_utf8_lossy()
            .into_owned()
    };
    for (name, value) in [
        ("userid", url.username()),
        ("password", url.password().unwrap_or_default()),
        ("database", url.path().trim_start_matches('/')),
    ] {
        if !value.is_empty() {
            settings.set(name, decoded(value));
        }
    }
    let mut server = decoded(url.host_str().unwrap_or_default());
    if let Some(port) = url.port() {
        server.push_str(&format!(":{port}"));
    }
    Ok((server, settings))
}

/// The host, the port and the instance of a server written as `tcp:host\instance,port`, where
/// `host:port` stands for `host,port`.
fn read_server(text: &str) -> Result<(String, Option<u16>, Option<String>), String> {
    let text = text.trim();
    let lower = text.to_ascii_lowercase();
    if ["np:", "lpc:", "\\"]
        .iter()
        .any(|other| lower.starts_with(other))
    {
        return Err(NOT_OVER_TCP.to_string());
    }
    let text = match lower.starts_with("tcp:") {
        true => &text["tcp:".len()..],
        false => text,
    };
    let (server, instance) = server_and_instance(text);
    let (host, of_server) = host_and_port(server)?;
    let (instance, of_instance) = match instance {
        Some(instance) => host_and_port(instance)?,
        None => (String::new(), None),
    };
    let host = match host.to_ascii_lowercase().as_str() {
        "." | "(.)" | "(local)" | "(localdb)" => "localhost".to_string(),
        _ => host,
    };
    Ok((
        host,
        of_server.or(of_instance),
        Some(instance).filter(|instance| !instance.is_empty()),
    ))
}

/// A name and the port after its comma or colon. The colons of an IPv6 address are its own.
fn host_and_port(text: &str) -> Result<(String, Option<u16>), String> {
    let is_address = text.contains("::") || text.matches(':').count() > 1;
    let parts = match text.rsplit_once(',') {
        Some(parts) => Some(parts),
        None if text.ends_with(']') || (is_address && !text.contains("]:")) => None,
        None => text.rsplit_once(':'),
    };
    let (host, port) = match parts {
        Some((host, port)) => (host, Some(port.trim())),
        None => (text, None),
    };
    let host = host.trim().trim_start_matches('[').trim_end_matches(']');
    let port = match port {
        Some(port) => Some(
            port.parse::<u16>()
                .ok()
                .filter(|port| *port > 0)
                .ok_or_else(|| NOT_A_PORT.to_string())?,
        ),
        None => None,
    };
    Ok((host.to_string(), port))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn login(user: &str, password: &str) -> SignIn {
        SignIn::Login {
            user: user.to_string(),
            password: password.to_string(),
        }
    }

    #[test]
    fn a_connection_string_is_read_in_each_form() {
        let expected = SqlServerTarget {
            host: "db.example.com".to_string(),
            place: Place::Port(1444),
            database: Some("shop".to_string()),
            is_encrypted: false,
            trusts_certificate: true,
            sign_in: login("reader", "p@ss"),
        };
        for text in [
            "mssql://reader:p%40ss@db.example.com:1444/shop?encrypt=false&trustServerCertificate=true",
            " SQLSERVER://reader:p%40ss@db.example.com:1444/?databaseName=shop&Encrypt=no&TrustServerCertificate=yes ",
            "jdbc:mssql://reader:p%40ss@db.example.com:1444/?database=shop&encrypt=false&trustServerCertificate=true",
            "jdbc:sqlserver://db.example.com:1444;databaseName=shop;user=reader;password=p@ss;encrypt=false;trustServerCertificate=true",
            "Server=tcp:db.example.com,1444;Initial Catalog=shop;User Id=reader;Password='p@ss';Encrypt=False;TrustServerCertificate=True",
            "Data Source=TCP:db.example.com:1444;Database=shop;UID=reader;PWD=\"p@ss\";Encrypt=off;Trust Server Certificate=1",
            "Address = db.example.com , 1444 ; Database = shop ; User = reader ; Password = {p@ss} ; Encrypt = Optional ; Trust Server Certificate = on",
        ] {
            assert_eq!(SqlServerTarget::read(text).as_ref(), Ok(&expected), "{text}");
        }
        assert!(!format!("{expected:?}").contains("p@ss"));
        assert_eq!((expected.port(), expected.refusal()), (Some(1444), None));

        // Encrypted, by a certificate that is checked, unless the string says otherwise.
        let plain = SqlServerTarget::read("Server=db.example.com;User Id=reader;Password=x");
        let plain = plain.map(|read| (read.database, read.is_encrypted, read.trusts_certificate));
        assert_eq!(plain, Ok((None, true, false)));
    }

    #[test]
    fn a_value_in_quotes_holds_semicolons() {
        for (text, password) in [
            (
                "Server=db;User Id=reader;Password='semi;colon'",
                "semi;colon",
            ),
            ("Server=db;User Id=reader;Password=\"it's;\"\"\"", "it's;\""),
            ("Server=db;Password={a;b}}c};User Id=reader", "a;b}c"),
            ("jdbc:sqlserver://db;user=reader;password={a;b}", "a;b"),
            // JDBC knows no other quotes.
            ("jdbc:sqlserver://db;user=reader;password='a", "'a"),
        ] {
            let sign_in = SqlServerTarget::read(text).map(|read| read.sign_in);
            assert!(sign_in == Ok(login("reader", password)), "{text}");
        }
    }

    #[test]
    fn a_server_has_a_port_or_an_instance() {
        let sales = || Place::Instance("SALES".to_string());
        for (text, host, place) in [
            ("Server=db.example.com", "db.example.com", Place::Port(1433)),
            ("Server=db.example.com\\SALES", "db.example.com", sales()),
            (
                "jdbc:sqlserver://db.example.com\\SALES;user=reader",
                "db.example.com",
                sales(),
            ),
            (
                "jdbc:sqlserver://db.example.com;instanceName=SALES",
                "db.example.com",
                sales(),
            ),
            (
                "mssql://db.example.com/shop?instanceName=SALES",
                "db.example.com",
                sales(),
            ),
            // The port that is named is the instance's.
            (
                "Server=tcp:db.example.com\\SALES,1440",
                "db.example.com",
                Place::Port(1440),
            ),
            (
                "Server=db.example.com,1440\\SALES",
                "db.example.com",
                Place::Port(1440),
            ),
            (
                "jdbc:sqlserver://db.example.com:1440;instanceName=SALES",
                "db.example.com",
                Place::Port(1440),
            ),
            ("Server=.\\SALES", "localhost", sales()),
            ("Server=(local)", "localhost", Place::Port(1433)),
            ("Server=192.0.2.7:1440", "192.0.2.7", Place::Port(1440)),
            ("Server=2001:db8::1", "2001:db8::1", Place::Port(1433)),
            ("Server=2001:db8::1,1440", "2001:db8::1", Place::Port(1440)),
            (
                "Server=[2001:db8::1]:1440",
                "2001:db8::1",
                Place::Port(1440),
            ),
            (
                "mssql://[2001:db8::1]:1440/shop",
                "2001:db8::1",
                Place::Port(1440),
            ),
            (
                "mssql://db.example.com?database=shop",
                "db.example.com",
                Place::Port(1433),
            ),
        ] {
            let read = SqlServerTarget::read(text).map(|read| (read.host, read.place));
            assert_eq!(read, Ok((host.to_string(), place)), "{text}");
        }
        let instance = SqlServerTarget::read("Server=db.example.com\\SALES");
        assert_eq!(instance.map(|read| read.port()), Ok(None));
    }

    #[test]
    fn a_string_that_leads_nowhere_says_why() {
        for (text, why) in [
            ("", NO_SERVER),
            ("Database=shop;Password=x", NO_SERVER),
            ("Server= ;Password=x", NO_SERVER),
            ("jdbc:sqlserver://;user=reader", NO_SERVER),
            ("Server=db.example.com,0", NOT_A_PORT),
            ("Server=db.example.com,sales", NOT_A_PORT),
            ("jdbc:sqlserver://db.example.com:70000", NOT_A_PORT),
            (
                "Server=np:\\\\db.example.com\\pipe\\sql\\query",
                NOT_OVER_TCP,
            ),
            ("Server=\\\\db.example.com\\pipe\\sql\\query", NOT_OVER_TCP),
            ("Server=lpc:db.example.com", NOT_OVER_TCP),
            (
                "mssql://reader:p@ss@db.example.com:sales/shop",
                "The connection string is not a URL.",
            ),
        ] {
            assert_eq!(
                SqlServerTarget::read(text).err().as_deref(),
                Some(why),
                "{text}"
            );
        }
    }

    #[test]
    fn a_string_says_how_it_signs_in() {
        let app = || SignIn::Entra(EntraCredential::app("tenant", "app", "s3cret"));
        let person = |tenant: Option<&str>| {
            SignIn::Entra(EntraCredential::person(
                tenant,
                "app",
                "ann@example.com",
                "x",
            ))
        };
        let machine = |client_id: Option<&str>| SignIn::Machine {
            client_id: client_id.map(str::to_string),
        };
        for (settings, sign_in) in [
            ("User Id=reader;Password=x", login("reader", "x")),
            ("Authentication=Sql Password;User Id=reader;Password=x", login("reader", "x")),
            ("Integrated Security=true;User Id=reader;Password=x", login("reader", "x")),
            ("Password=x", login("", "x")),
            // Microsoft Entra ID, with what the string holds.
            (
                "Authentication=Active Directory Password;User Id=ann@example.com;Password=x;Client Id=app;Tenant Id=tenant",
                person(Some("tenant")),
            ),
            (
                "Authentication=ActiveDirectoryPassword;User Id=ann@example.com;Password=x;Client Id=app",
                person(None),
            ),
            (
                "Authentication=ActiveDirectoryPassword;User Id=ann@example.com;Password=x",
                SignIn::Refused(NO_CLIENT),
            ),
            (
                "Authentication=Active Directory Service Principal;Client Id=app;Client Secret=s3cret;Tenant Id=tenant",
                app(),
            ),
            (
                "Authentication=ActiveDirectoryServicePrincipal;User Id=app;Password=s3cret;Tenant Id=tenant",
                app(),
            ),
            (
                "Authentication=ActiveDirectoryServicePrincipal;User Id=app;Password=s3cret",
                SignIn::Refused(NO_TENANT),
            ),
            (
                "Authentication=ActiveDirectoryIntegrated;Client Id=app;Client Secret=s3cret;Tenant Id=tenant",
                app(),
            ),
            (
                "Authentication=ActiveDirectoryIntegrated;Token=header.claims.signature",
                SignIn::Token("header.claims.signature".to_string()),
            ),
            // As the machine that connects.
            ("Authentication=ActiveDirectoryIntegrated", machine(None)),
            ("Authentication=ActiveDirectoryDefault", machine(None)),
            ("Authentication=ActiveDirectoryDefault;Client Id=app", machine(Some("app"))),
            (
                "Authentication=Active Directory Managed Identity;User Id=app",
                machine(Some("app")),
            ),
            // The ways that end in a sentence.
            (
                "Authentication=Active Directory Interactive;User Id=ann@example.com",
                SignIn::Refused(ASKS_A_PERSON),
            ),
            ("Authentication=NTLM;User Id=ann;Password=x", SignIn::Refused(WINDOWS_ACCOUNT)),
            ("User Id=CORP\\ann;Password=x", SignIn::Refused(WINDOWS_ACCOUNT)),
            ("Integrated Security=SSPI", SignIn::Refused(AS_THE_PROCESS)),
            ("Trusted_Connection=Yes", SignIn::Refused(AS_THE_PROCESS)),
        ] {
            let read = SqlServerTarget::read(&format!("Server=db.example.com;{settings}"));
            assert!(read.map(|read| read.sign_in) == Ok(sign_in), "{settings}");
        }
    }

    #[test]
    fn a_server_of_oneuptime_signs_in_with_what_a_string_holds_alone() {
        for (settings, refusal) in [
            ("User Id=reader;Password=x", None),
            ("Authentication=ActiveDirectoryIntegrated;Token=abc", None),
            (
                "Authentication=ActiveDirectoryIntegrated",
                Some(AS_THE_MACHINE),
            ),
            (
                "Authentication=ActiveDirectoryManagedIdentity;User Id=app",
                Some(AS_THE_MACHINE),
            ),
            ("User Id=CORP\\ann;Password=x", Some(WINDOWS_ACCOUNT)),
            ("Integrated Security=true", Some(AS_THE_PROCESS)),
        ] {
            let read = SqlServerTarget::read(&format!("Server=db.example.com;{settings}"));
            assert_eq!(read.map(|read| read.refusal()), Ok(refusal), "{settings}");
        }
        // Whoever has a Windows account is told what to use in its place.
        assert!(WINDOWS_ACCOUNT.contains("Use a SQL Server login"));
    }
}
