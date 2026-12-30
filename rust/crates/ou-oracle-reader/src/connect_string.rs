//! Where a connect string says an Oracle database is.
//!
//! It is `host:port/service` or a descriptor, `(DESCRIPTION=...)`, and it is read here alone. The
//! driver gets a descriptor written anew from what was read, and never sees the string itself.

use std::fmt;
use std::net::Ipv4Addr;
use std::path::PathBuf;

/// The port of an address that names none.
const DEFAULT_PORT: u16 = 1521;
/// The most addresses a connect string may name.
const MAX_ADDRESSES: usize = 32;
/// How many parts may stand in one another. A descriptor needs six.
const MAX_DEPTH: usize = 8;
/// The most characters of a value that goes on to the database.
const MAX_VALUE: usize = 1024;

/// How addresses, lists of them and descriptions are gone through.
const ORDER: [&str; 3] = ["failover", "load_balance", "source_route"];
/// The same of a description, and the size of its packets.
const OF_A_DESCRIPTION: [&str; 4] = ["failover", "load_balance", "source_route", "sdu"];
/// What the database is told of what the client wants of it.
const CONNECT_DATA: [&str; 10] = [
    "service_name",
    "sid",
    "instance_name",
    "server",
    "connection_id_prefix",
    "pool_boundary",
    "pool_connection_class",
    "pool_name",
    "pool_purity",
    "use_tcp_fast_open",
];

const UNREADABLE: &str = "The Oracle connect string cannot be read. Write host:1521/SERVICE, or a descriptor: (DESCRIPTION=(ADDRESS=(PROTOCOL=TCP)(HOST=host)(PORT=1521))(CONNECT_DATA=(SERVICE_NAME=SERVICE))).";
const NO_SERVICE: &str =
    "The Oracle connect string names no service. Write host:1521/SERVICE, or a descriptor.";
const NO_HOST: &str = "Every address of an Oracle connect string needs a host.";
const PROXY: &str = "OneUptime connects to an Oracle database itself, so its connect string cannot name an https_proxy.";

/// An address of a database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    /// The host, in lower case and without the brackets of an IPv6 address.
    pub host: String,
    /// The port.
    pub port: u16,
    /// Whether it is reached over TLS (`TCPS`).
    pub is_tls: bool,
}

impl Address {
    /// The address a listener sends a client on to: `(ADDRESS=...)`, alone or in a description.
    pub(crate) fn read(text: &str) -> Option<Self> {
        let part = Reader::read(text)?;
        let address = match part.name.as_str() {
            "address" => &part,
            _ => part.anywhere("address")?,
        };
        Self::of(address).ok()
    }

    /// A port of this machine.
    fn here(port: u16) -> Self {
        Self {
            host: Ipv4Addr::LOCALHOST.to_string(),
            port,
            is_tls: false,
        }
    }

    fn of(part: &Part) -> Result<Self, String> {
        let port = part.text("port").map(|port| {
            let read = port.parse();
            read.map_err(|_| format!("{port} is not a port of an Oracle database."))
        });
        let is_tls = match part.text("protocol").map(str::to_lowercase).as_deref() {
            None | Some("tcp") => false,
            Some("tcps") => true,
            Some(other) => {
                return Err(format!(
                    "An Oracle database is reached by TCP or TCPS, and not by {other}."
                ))
            }
        };
        Ok(Self {
            host: part.text("host").and_then(bare_host).ok_or(NO_HOST)?,
            port: port.unwrap_or(Ok(DEFAULT_PORT))?,
            is_tls,
        })
    }

    /// The host as it stands beside a port.
    fn bracketed(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        }
    }

    /// The part of a descriptor that names it, as the driver writes it.
    fn part(&self) -> String {
        let protocol = if self.is_tls { "tcps" } else { "tcp" };
        let host = self.bracketed();
        format!(
            "(ADDRESS=(PROTOCOL={protocol})(HOST={host})(PORT={}))",
            self.port
        )
    }

    /// `connect_data`, which the driver made of [`ConnectString::descriptor`], with this address
    /// where it has the port `port` of this machine.
    pub(crate) fn put_back(&self, port: u16, connect_data: &str) -> String {
        connect_data.replace(&Self::here(port).part(), &self.part())
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.bracketed(), self.port)
    }
}

/// `host` without brackets and in lower case, if it can be the name or the address of one.
fn bare_host(host: &str) -> Option<String> {
    let bracketed = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'));
    let bare = bracketed.unwrap_or(host).trim();
    let may_be = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ':');
    (!bare.is_empty() && bare.chars().all(may_be)).then(|| bare.to_lowercase())
}

/// Names and values that go on to the driver as they are.
type Settings = Vec<(&'static str, String)>;

/// The addresses of which one is connected to, and in what order they are tried.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AddressList {
    order: Settings,
    addresses: Vec<Address>,
}

/// What a connect string asks of the certificate of its database.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Security {
    /// Whether it does not matter whom it is for (`SSL_SERVER_DN_MATCH=OFF`).
    pub(crate) is_for_anybody: bool,
    /// Whom it has to be for, in place of the host (`SSL_SERVER_CERT_DN`).
    pub(crate) subject: Option<String>,
    /// The folder of the wallet: authorities to trust, and the client's own certificate.
    pub(crate) wallet: Option<PathBuf>,
}

impl Security {
    fn of(description: &Part) -> Self {
        let text = |name| description.anywhere(name).and_then(Part::own_text);
        let wallet = description
            .anywhere("wallet_location")
            .or_else(|| description.anywhere("my_wallet_directory"))
            .and_then(|wallet| {
                wallet
                    .own_text()
                    .or_else(|| wallet.anywhere("directory")?.own_text())
            });
        let is_off = |said: &str| ["off", "no", "false"].contains(&said.to_lowercase().as_str());
        Self {
            is_for_anybody: text("ssl_server_dn_match").is_some_and(is_off),
            subject: text("ssl_server_cert_dn").map(str::to_string),
            wallet: wallet.map(PathBuf::from),
        }
    }
}

/// One way to a database.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Description {
    order: Settings,
    lists: Vec<AddressList>,
    connect_data: Settings,
    security: Security,
}

impl Description {
    fn of(part: &Part) -> Result<Self, String> {
        let mut lists = Vec::new();
        for list in part.parts() {
            let (order, addresses) = match list.name.as_str() {
                "address" => (Settings::new(), vec![Address::of(list)?]),
                "address_list" => {
                    let addresses = list.all("address").into_iter().map(Address::of);
                    (
                        settings(&[list], &ORDER)?,
                        addresses.collect::<Result<_, _>>()?,
                    )
                }
                _ => continue,
            };
            if addresses.is_empty() {
                return Err(NO_HOST.to_string());
            }
            lists.push(AddressList { order, addresses });
        }
        if lists.is_empty() {
            return Err(NO_HOST.to_string());
        }
        Ok(Self {
            order: settings(&[part], &OF_A_DESCRIPTION)?,
            lists,
            connect_data: settings(&part.all("connect_data"), &CONNECT_DATA)?,
            security: Security::of(part),
        })
    }

    fn addresses(&self) -> impl Iterator<Item = &Address> {
        self.lists.iter().flat_map(|list| &list.addresses)
    }

    /// Itself, with the next of `ports` of this machine in place of each address.
    fn at(&self, ports: &mut impl Iterator<Item = u16>) -> String {
        let mut written = write(&self.order);
        for list in &self.lists {
            let places = list.addresses.iter().zip(&mut *ports);
            let places: String = places.map(|(_, port)| Address::here(port).part()).collect();
            written += &format!("(ADDRESS_LIST={}{places})", write(&list.order));
        }
        let connect_data = write(&self.connect_data);
        format!("(DESCRIPTION={written}(CONNECT_DATA={connect_data}))")
    }
}

/// Where a connect string says a database is, and what it asks of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectString {
    order: Settings,
    descriptions: Vec<Description>,
}

impl ConnectString {
    /// Reads `host:port/service` or a descriptor, or says why it cannot be read.
    pub fn read(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let root = if text.starts_with('(') {
            Reader::read(text).ok_or(UNREADABLE)?
        } else {
            easy_connect(text)?
        };
        if root.anywhere("https_proxy").is_some() {
            return Err(PROXY.to_string());
        }
        let is_list = root.name == "description_list";
        let ways = if is_list {
            root.all("description")
        } else {
            vec![&root]
        };
        if ways.is_empty() || ways.iter().any(|way| way.name != "description") {
            return Err(UNREADABLE.to_string());
        }
        let read = Self {
            order: if is_list {
                settings(&[&root], &ORDER)?
            } else {
                Settings::new()
            },
            descriptions: ways
                .into_iter()
                .map(Description::of)
                .collect::<Result<_, _>>()?,
        };
        if read.addresses().count() > MAX_ADDRESSES {
            return Err(format!(
                "An Oracle connect string may name {MAX_ADDRESSES} addresses, and this one names more."
            ));
        }
        Ok(read)
    }

    /// Every address it names, in the order it has them.
    pub fn addresses(&self) -> impl Iterator<Item = &Address> {
        self.descriptions.iter().flat_map(Description::addresses)
    }

    /// The service it names first.
    pub fn service(&self) -> Option<&str> {
        let data = self.descriptions.iter().flat_map(|way| &way.connect_data);
        let mut services = data.filter(|(name, _)| *name == "service_name");
        services.next().map(|(_, service)| service.as_str())
    }

    /// Whether it names a wallet, which is a folder of the machine that connects.
    pub fn names_a_wallet(&self) -> bool {
        self.descriptions
            .iter()
            .any(|way| way.security.wallet.is_some())
    }

    /// Every address, and what is asked of the certificate there.
    pub(crate) fn ways(&self) -> impl Iterator<Item = (&Address, &Security)> {
        self.descriptions
            .iter()
            .flat_map(|way| way.addresses().map(move |address| (address, &way.security)))
    }

    /// What the driver gets: the same, with one of `ports` of this machine in place of each
    /// address, in their order.
    pub(crate) fn descriptor(&self, ports: impl IntoIterator<Item = u16>) -> String {
        let mut ports = ports.into_iter();
        let ways: String = self
            .descriptions
            .iter()
            .map(|way| way.at(&mut ports))
            .collect();
        format!("(DESCRIPTION_LIST={}{ways})", write(&self.order))
    }
}

/// Those of `names` that `parts` say something of, the last of each, as the driver takes it.
fn settings(parts: &[&Part], names: &[&'static str]) -> Result<Settings, String> {
    let is_plain = |c: char| !c.is_control() && !matches!(c, '(' | ')' | '=' | '"' | '\'');
    let mut found = Settings::new();
    for &name in names {
        let Some(value) = parts.iter().rev().find_map(|part| part.text(name)) else {
            continue;
        };
        if value.chars().count() > MAX_VALUE || !value.chars().all(is_plain) {
            return Err(format!(
                "An Oracle connect string cannot have this for its {}.",
                name.to_uppercase()
            ));
        }
        found.push((name, value.to_string()));
    }
    Ok(found)
}

fn write(settings: &Settings) -> String {
    let part = |(name, value): &(&str, String)| format!("({}={value})", name.to_uppercase());
    settings.iter().map(part).collect()
}

/// A part of a descriptor: `(NAME=value)`, its name in lower case.
#[derive(Debug)]
struct Part {
    name: String,
    value: Value,
}

#[derive(Debug)]
enum Value {
    Text(String),
    Parts(Vec<Part>),
}

impl Part {
    fn new(name: &str, value: Value) -> Self {
        Self {
            name: name.to_lowercase(),
            value,
        }
    }

    fn of_text(name: &str, text: &str) -> Self {
        Self::new(name, Value::Text(text.trim().to_string()))
    }

    fn parts(&self) -> &[Part] {
        match &self.value {
            Value::Parts(parts) => parts,
            Value::Text(_) => &[],
        }
    }

    /// Its parts named `name`.
    fn all(&self, name: &str) -> Vec<&Part> {
        let parts = self.parts().iter();
        parts.filter(|part| part.name == name).collect()
    }

    /// Its text, if it has any.
    fn own_text(&self) -> Option<&str> {
        match &self.value {
            Value::Text(text) if !text.is_empty() => Some(text),
            _ => None,
        }
    }

    /// The text of the last of its parts named `name` that has any.
    fn text(&self, name: &str) -> Option<&str> {
        let mut last_first = self.all(name).into_iter().rev();
        last_first.find_map(Part::own_text)
    }

    /// The last part named `name` in it, however deep.
    fn anywhere(&self, name: &str) -> Option<&Part> {
        let mut inside = self.parts().iter().rev();
        inside.find_map(|part| {
            if part.name == name {
                Some(part)
            } else {
                part.anywhere(name)
            }
        })
    }
}

/// Reads a descriptor, a part at a time.
struct Reader<'a> {
    rest: &'a str,
}

impl Reader<'_> {
    /// The first part of `text`, if it is one.
    fn read(text: &str) -> Option<Part> {
        let mut reader = Reader { rest: text };
        reader.passes('(').then(|| reader.part(1))?
    }

    /// Whether `next` comes next, after any white space, and is passed over.
    fn passes(&mut self, next: char) -> bool {
        let rest = self.rest.trim_start().strip_prefix(next);
        self.rest = rest.unwrap_or(self.rest);
        rest.is_some()
    }

    /// `NAME=value)`, what comes after the parenthesis that opens a part.
    fn part(&mut self, depth: usize) -> Option<Part> {
        if depth > MAX_DEPTH {
            return None;
        }
        let of_a_name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.');
        let from_name = self.rest.trim_start();
        let rest = from_name.trim_start_matches(of_a_name);
        let name = &from_name[..from_name.len() - rest.len()];
        self.rest = rest;
        if name.is_empty() || !self.passes('=') {
            return None;
        }
        Some(Part::new(name, self.value(depth)?))
    }

    /// The value of a part, with the parenthesis that closes it.
    fn value(&mut self, depth: usize) -> Option<Value> {
        if self.passes('"') {
            let (text, rest) = self.rest.split_once('"')?;
            self.rest = rest;
            let value = Value::Text(text.to_string());
            return self.passes(')').then_some(value);
        }
        let mut parts = Vec::new();
        while self.passes('(') {
            parts.push(self.part(depth + 1)?);
        }
        if !parts.is_empty() {
            return self.passes(')').then_some(Value::Parts(parts));
        }
        let (text, rest) = self.rest.split_once(')')?;
        self.rest = rest;
        Some(Value::Text(text.trim().to_string()))
    }
}

/// `[protocol:]//host:port,host:port;host:port/service:server/instance?name=value&name=value` as
/// the description it stands for. Only a host and the service have to be there.
fn easy_connect(text: &str) -> Result<Part, String> {
    let is_protocol = |text: &str| {
        !text.is_empty()
            && text
                .chars()
                .all(|c| c.is_alphabetic() || matches!(c, '-' | '_'))
    };
    let (protocol, place) = match text.split_once("//") {
        Some(("", place)) => ("tcp", place),
        Some((before, place)) => match before.strip_suffix(':') {
            Some(protocol) if is_protocol(protocol) => (protocol, place),
            _ => ("tcp", text),
        },
        None => ("tcp", text),
    };
    let (place, parameters) = place.split_once('?').unwrap_or((place, ""));
    let (hosts, wanted) = place.split_once('/').ok_or(NO_SERVICE)?;
    let (wanted, instance) = wanted.split_once('/').unwrap_or((wanted, ""));
    let (service, server) = wanted.split_once(':').unwrap_or((wanted, ""));
    if service.trim().is_empty() {
        return Err(NO_SERVICE.to_string());
    }
    let mut parts: Vec<Part> = hosts
        .split(';')
        .map(|hosts| address_list(protocol, hosts))
        .collect();
    parts.push(Part::new(
        "connect_data",
        Value::Parts(vec![
            Part::of_text("service_name", service),
            Part::of_text("server", server),
            Part::of_text("instance_name", instance),
        ]),
    ));
    let parameters = parameters.split('&').filter_map(|one| one.split_once('='));
    parts.extend(
        parameters.map(|(name, value)| {
            Part::of_text(name.trim(), value.trim().trim_matches(['"', '\'']))
        }),
    );
    Ok(Part::new("description", Value::Parts(parts)))
}

/// `host:port,host:port`. A port is that of the hosts before it that have none, too.
fn address_list(protocol: &str, hosts: &str) -> Part {
    let mut places: Vec<(&str, Option<&str>)> = Vec::new();
    for one in hosts.split(',').map(str::trim) {
        let host_ends = one.find(']').map_or(0, |bracket| bracket + 1);
        let port = one[host_ends..].find(':').map(|colon| host_ends + colon);
        places.push((&one[..port.unwrap_or(one.len())], None));
        if let Some(port) = port {
            let without = places
                .iter_mut()
                .rev()
                .take_while(|place| place.1.is_none());
            without.for_each(|place| place.1 = Some(&one[port + 1..]));
        }
    }
    let address = |(host, port): (&str, Option<&str>)| {
        let mut parts = vec![
            Part::of_text("protocol", protocol),
            Part::of_text("host", host),
        ];
        parts.extend(port.map(|port| Part::of_text("port", port)));
        Part::new("address", Value::Parts(parts))
    };
    let addresses = places.into_iter().map(address).collect();
    Part::new("address_list", Value::Parts(addresses))
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// `text`'s addresses, each as `[tcps://]host:port`.
    fn addresses(text: &str) -> Result<Vec<String>, String> {
        let place = ConnectString::read(text)?;
        let written = place.addresses().map(|at| {
            let scheme = if at.is_tls { "tcps://" } else { "" };
            format!("{scheme}{at}")
        });
        Ok(written.collect())
    }

    /// What the driver makes of `text`, which it sends to the listener.
    fn as_the_driver_writes(text: &str) -> Result<String, Box<dyn std::error::Error>> {
        let config = oracledb::Config::default().set_connect_string(text)?;
        Ok(config.get_connect_descriptor())
    }

    /// Connect strings, and the addresses each names.
    const PLACES: [(&str, &[&str]); 16] = [
        ("db.example.com:1522/ORCL", &["db.example.com:1522"]),
        ("DB.example.com/ORCL", &["db.example.com:1521"]),
        ("//db.example.com:1522/ORCL", &["db.example.com:1522"]),
        ("tcp://db.example.com/ORCL:dedicated/orcl1", &["db.example.com:1521"]),
        ("tcps://db.example.com:2484/ORCL", &["tcps://db.example.com:2484"]),
        ("[2001:db8::1]:1522/ORCL", &["[2001:db8::1]:1522"]),
        ("198.51.100.7/ORCL", &["198.51.100.7:1521"]),
        ("db1.example.com:1522,db2.example.com/ORCL", &["db1.example.com:1522", "db2.example.com:1521"]),
        // A port is that of the hosts before it, too.
        ("db1.example.com,db2.example.com:1522/ORCL", &["db1.example.com:1522", "db2.example.com:1522"]),
        ("db1.example.com:1522;db2.example.com:1523/ORCL", &["db1.example.com:1522", "db2.example.com:1523"]),
        ("tcps://db1.example.com:1,db2.example.com:2;db3.example.com:3/ORCL?expire_time=1", &["tcps://db1.example.com:1", "tcps://db2.example.com:2", "tcps://db3.example.com:3"]),
        ("db.example.com/ORCL?ssl_server_cert_dn=\"CN=db\"&x=tcp://other.example.com", &["db.example.com:1521"]),
        ("(DESCRIPTION=(ADDRESS=(PROTOCOL=TCP)(HOST=db.example.com)(PORT=1522))(CONNECT_DATA=(SERVICE_NAME=ORCL)))", &["db.example.com:1522"]),
        ("( description = ( address = ( host = [2001:db8::1] ) ( protocol = tcps ) ) ( connect_data = ( sid = ORCL ) ) )", &["tcps://[2001:db8::1]:1521"]),
        ("(DESCRIPTION=(ADDRESS_LIST=(LOAD_BALANCE=ON)(ADDRESS=(HOST=db1.example.com)(PORT=1))(ADDRESS=(HOST=db2.example.com)(PORT=2)))(ADDRESS_LIST=(ADDRESS=(HOST=db3.example.com)(PORT=3)))(CONNECT_DATA=(SERVICE_NAME=ORCL)))", &["db1.example.com:1", "db2.example.com:2", "db3.example.com:3"]),
        ("(DESCRIPTION_LIST=(FAILOVER=ON)(DESCRIPTION=(ADDRESS=(HOST=db1.example.com)(PORT=1))(CONNECT_DATA=(SERVICE_NAME=A)))(DESCRIPTION=(ADDRESS=(HOST=db2.example.com)(PORT=2))(CONNECT_DATA=(SERVICE_NAME=B))))", &["db1.example.com:1", "db2.example.com:2"]),
    ];

    #[test]
    fn every_address_is_read_and_the_driver_gets_ports_of_this_machine_alone() -> TestResult {
        for (text, named) in PLACES {
            assert_eq!(addresses(text)?, *named, "{text}");
            let place = ConnectString::read(text)?;
            let ports = 40001..;
            let ours = as_the_driver_writes(&place.descriptor(ports.clone()))?;
            let mut hosts = ours.matches("(HOST=").count();
            hosts -= ours.matches("(HOST=127.0.0.1)").count();
            // The driver tells its own machine's name too.
            assert!(hosts <= 1, "{ours}");
            for at in place.addresses() {
                assert!(!ours.contains(&at.host), "{ours}");
            }
            // The listener is told of the addresses that were named, as if the driver knew them.
            let told = place.addresses().zip(ports);
            let told = told.fold(ours, |told, (at, port)| at.put_back(port, &told));
            assert!(!told.contains("127.0.0.1"), "{told}");
            for at in place.addresses() {
                assert!(told.contains(&at.part()), "{told}");
            }
        }
        Ok(())
    }

    #[test]
    fn what_is_asked_of_the_database_goes_on_to_the_driver() -> TestResult {
        for (text, wanted) in [
            (
                "db.example.com:1522/ORCL:dedicated/orcl1?pool_boundary=statement&sdu=16384",
                "(SDU=16384)|(SERVICE_NAME=ORCL)|(SERVER=dedicated)|(INSTANCE_NAME=orcl1)",
            ),
            (
                "(DESCRIPTION=(LOAD_BALANCE=ON)(ADDRESS_LIST=(FAILOVER=OFF)(ADDRESS=(HOST=db1.example.com))(ADDRESS=(HOST=db2.example.com)))(CONNECT_DATA=(SID=ORCL)(SERVER=SHARED)))",
                "(LOAD_BALANCE=ON)|(FAILOVER=OFF)|(SID=ORCL)|(SERVER=SHARED)",
            ),
        ] {
            // Each is handed on as it was written, and the driver takes it to the listener.
            let ours = ConnectString::read(text)?.descriptor(1..);
            let sent = as_the_driver_writes(&ours)?.to_lowercase();
            for part in wanted.split('|') {
                assert!(ours.contains(part), "{part}: {ours}");
                assert!(sent.contains(&part.to_lowercase()), "{part}: {sent}");
            }
        }
        Ok(())
    }

    #[test]
    fn the_service_and_the_wallet_are_told() -> TestResult {
        let easy = ConnectString::read("db.example.com/ORCL?wallet_location=\"/opt/wallet\"")?;
        assert_eq!(easy.service(), Some("ORCL"));
        assert!(easy.names_a_wallet());
        let descriptor = |security: &str| {
            ConnectString::read(&format!(
                "(DESCRIPTION=(ADDRESS=(HOST=db.example.com))(CONNECT_DATA=(SID=A)){security})"
            ))
        };
        assert_eq!(descriptor("")?.service(), None);
        for (security, is_wallet) in [
            ("", false),
            ("(SECURITY=(SSL_SERVER_DN_MATCH=ON))", false),
            ("(SECURITY=(MY_WALLET_DIRECTORY=/opt/wallet))", true),
            ("(security=(wallet_location=/opt/wallet))", true),
            ("(SECURITY=(WALLET_LOCATION=(SOURCE=(METHOD=FILE)(METHOD_DATA=(DIRECTORY=/opt/wallet)))))", true),
        ] {
            assert_eq!(descriptor(security)?.names_a_wallet(), is_wallet, "{security}");
        }
        Ok(())
    }

    #[test]
    fn a_string_that_leaves_a_question_open_is_refused() {
        let nested = "(A=".repeat(40) + &")".repeat(40);
        let many = vec!["db.example.com"; 33].join(",") + "/ORCL";
        let service = format!("db.example.com/{}", "a".repeat(1025));
        for (text, why) in [
            ("", NO_SERVICE),
            ("db.example.com", NO_SERVICE),
            ("db.example.com:1521/", NO_SERVICE),
            ("db.example.com:1521/?expire_time=1", NO_SERVICE),
            (":1521/ORCL", NO_HOST),
            ("db.example.com,:1521/ORCL", NO_HOST),
            ("db.example.com;/ORCL", NO_HOST),
            ("reader@db.example.com/ORCL", NO_HOST),
            ("[2001:db8::1/ORCL", NO_HOST),
            ("db.example.com:port/ORCL", "is not a port"),
            ("db.example.com:70000/ORCL", "is not a port"),
            ("ipc://db.example.com/ORCL", "TCP or TCPS"),
            (
                "db.example.com/ORCL)(ADDRESS=(HOST=other.example.com)",
                "SERVICE_NAME",
            ),
            ("db.example.com/ORCL?https_proxy=proxy.example.com", PROXY),
            (&many, "names more"),
            (&service, "SERVICE_NAME"),
            ("(", UNREADABLE),
            ("()", UNREADABLE),
            ("(DESCRIPTION)", UNREADABLE),
            ("(DESCRIPTION=", UNREADABLE),
            ("(DESCRIPTION=(ADDRESS=(HOST=db.example.com))", UNREADABLE),
            ("(ADDRESS=(HOST=db.example.com))", UNREADABLE),
            (
                "(DESCRIPTION_LIST=(ADDRESS=(HOST=db.example.com)))",
                UNREADABLE,
            ),
            (&nested, UNREADABLE),
            ("(DESCRIPTION=(CONNECT_DATA=(SERVICE_NAME=ORCL)))", NO_HOST),
            ("(DESCRIPTION=(ADDRESS_LIST=(LOAD_BALANCE=ON)))", NO_HOST),
            ("(DESCRIPTION=(ADDRESS=(PORT=1521)))", NO_HOST),
            (
                "(DESCRIPTION=(ADDRESS=(HOST=))(ADDRESS=(HOST=db.example.com)))",
                NO_HOST,
            ),
            ("(DESCRIPTION=(ADDRESS=(HOST=/tmp/socket)))", NO_HOST),
            (
                "(DESCRIPTION=(ADDRESS=(PROTOCOL=IPC)(KEY=EXTPROC)))",
                "TCP or TCPS",
            ),
            (
                "(DESCRIPTION=(HTTPS_PROXY=proxy.example.com)(ADDRESS=(HOST=db.example.com)))",
                PROXY,
            ),
        ] {
            let said = ConnectString::read(text).err().unwrap_or_default();
            assert!(said.contains(why), "{text}: {said}");
        }
    }
}
