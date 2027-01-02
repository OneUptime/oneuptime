//! What a test of a client's trust needs: a certificate authority made as the
//! test runs (no key is committed), and a way to run the test again with an
//! environment of its own (a test may not change its own: that is `unsafe`,
//! which the workspace forbids). A process reads `NODE_EXTRA_CA_CERTS` once
//! (see [`crate::TrustRoots::of_process`]), so each setting is a child's.
//!
//! And an outbound proxy for the requests of such a child ([`run_behind_a_proxy`]), a server
//! that keeps who calls it ([`CalledServer`]), and one of HTTPS ([`https_server`]).

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use parking_lot::Mutex;
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
use reqwest::ClientBuilder;
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use std::ffi::OsString;
use std::fmt;
use std::io::{ErrorKind, Write};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio_rustls::TlsAcceptor;
use url::Url;

/// Why a test's setup failed.
pub type TestError = Box<dyn std::error::Error + Send + Sync>;

/// A certificate authority of the test's own.
pub struct TestCa {
    issuer: CertifiedIssuer<'static, KeyPair>,
}

impl fmt::Debug for TestCa {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TestCa").finish_non_exhaustive()
    }
}

impl TestCa {
    /// A new authority, `name` its common name.
    pub fn new(name: &str) -> Result<Self, TestError> {
        let mut params = CertificateParams::new(Vec::<String>::new())?;
        params.distinguished_name.push(DnType::CommonName, name);
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        Ok(Self {
            issuer: CertifiedIssuer::self_signed(params, KeyPair::generate()?)?,
        })
    }

    /// Its certificate, as PEM.
    pub fn pem(&self) -> String {
        self.issuer.pem()
    }

    /// A file holding its certificate as PEM, gone when it is dropped.
    pub fn pem_file(&self) -> Result<tempfile::NamedTempFile, TestError> {
        let mut file = tempfile::NamedTempFile::new()?;
        file.write_all(self.pem().as_bytes())?;
        Ok(file)
    }

    /// The TLS config of a server presenting a certificate this authority
    /// signed for `names`, each a DNS name or an IP address.
    pub fn server_config(&self, names: &[&str]) -> Result<rustls::ServerConfig, TestError> {
        let key = KeyPair::generate()?;
        let names: Vec<String> = names.iter().map(|name| (*name).to_string()).collect();
        let leaf = CertificateParams::new(names)?.signed_by(&key, &self.issuer)?;
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let leaf_key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der()));
        Ok(rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(vec![leaf.der().clone()], leaf_key)?)
    }
}

/// An address of this machine whose port never answers, as that of a machine that is down: the
/// queue of its listener is full, and Linux drops what more people send. It is another one than
/// 127.0.0.1, so a server there can have the same port: the first after it where nobody has the
/// port yet, as another test may by chance.
#[derive(Debug)]
pub struct SilentAddress {
    address: SocketAddr,
    _full: (TcpListener, TcpStream),
}

impl SilentAddress {
    /// The one with this port.
    pub async fn on(port: u16) -> std::io::Result<Self> {
        let mut last = 2;
        let listener = loop {
            let socket = TcpSocket::new_v4()?;
            match socket.bind(SocketAddr::from(([127, 0, 0, last], port))) {
                Ok(()) => break socket.listen(0)?,
                Err(error) if error.kind() == ErrorKind::AddrInUse && last < 20 => last += 1,
                Err(error) => return Err(error),
            }
        };
        let address = listener.local_addr()?;
        let queued = TcpStream::connect(address).await?;
        Ok(Self {
            address,
            _full: (listener, queued),
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }
}

/// A server that answers every request with the same JSON, and keeps who sent it as a firewall in
/// front of OneUptime reads it. It serves until the test ends.
#[derive(Debug)]
pub struct CalledServer {
    address: SocketAddr,
    callers: Arc<Mutex<Vec<String>>>,
}

impl CalledServer {
    /// One that answers with `json`.
    pub async fn answering(json: &str) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let callers = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&callers);
        let answer = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{json}",
            json.len()
        );
        tokio::spawn(async move {
            while let Ok((mut connection, _)) = listener.accept().await {
                let (seen, answer) = (Arc::clone(&seen), answer.clone());
                tokio::spawn(async move { keep_the_caller(&mut connection, &seen, &answer).await });
            }
        });
        Ok(Self { address, callers })
    }

    /// Its address, without a slash at the end.
    pub fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    /// Each request so far with its `User-Agent`: `POST /probe-ingest/alive OneUptime-Probe/19.0.0`,
    /// or `POST /probe-ingest/alive ` of one that has none.
    pub fn callers(&self) -> Vec<String> {
        self.callers.lock().clone()
    }
}

/// Reads the one request of a connection to a [`CalledServer`], keeps who sent it, and answers it.
async fn keep_the_caller(
    connection: &mut TcpStream,
    callers: &Mutex<Vec<String>>,
    answer: &str,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(connection);
    let (request, head) = read_head(&mut reader).await?;
    let user_agent = header(&head, "user-agent").unwrap_or_default();
    callers.lock().push(format!("{request} {user_agent}"));
    read_body(&mut reader, &head).await?;
    reader.get_mut().write_all(answer.as_bytes()).await
}

/// An HTTPS server on 127.0.0.1 that presents a certificate which `ca` signed for `names`, and
/// answers every request it reads in full with 200: its base URL, and how many it took.
pub async fn https_server(
    ca: &TestCa,
    names: &[&str],
) -> Result<(String, Arc<AtomicUsize>), TestError> {
    let acceptor = TlsAcceptor::from(Arc::new(ca.server_config(names)?));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("https://{}", listener.local_addr()?);
    let taken = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&taken);
    tokio::spawn(async move {
        while let Ok((connection, _)) = listener.accept().await {
            let (acceptor, counted) = (acceptor.clone(), Arc::clone(&counted));
            tokio::spawn(async move {
                let mut reader = BufReader::new(acceptor.accept(connection).await?);
                let (_, head) = read_head(&mut reader).await?;
                read_body(&mut reader, &head).await?;
                counted.fetch_add(1, Ordering::SeqCst);
                let answer = b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
                reader.get_mut().write_all(answer).await?;
                reader.get_mut().shutdown().await
            });
        }
    });
    Ok((base, taken))
}

/// What a request asks for ("POST /alert"), and its headers' lines. A connection that ends before
/// it asked for anything is an error.
async fn read_head(
    reader: &mut BufReader<impl AsyncRead + Unpin>,
) -> std::io::Result<(String, Vec<String>)> {
    let mut head: Vec<String> = Vec::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).await? == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        match line.trim_end() {
            "" => break,
            line => head.push(line.to_string()),
        }
    }
    let request = head.first().map(String::as_str).unwrap_or_default();
    Ok((request.trim_end_matches(" HTTP/1.1").to_string(), head))
}

/// The header `name` of a request's `head`.
fn header<'a>(head: &'a [String], name: &str) -> Option<&'a str> {
    head.iter().skip(1).find_map(|line| {
        let (named, value) = line.split_once(':')?;
        named.eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

/// Reads a request's body, as long as its `head` says.
async fn read_body(
    reader: &mut BufReader<impl AsyncRead + Unpin>,
    head: &[String],
) -> std::io::Result<()> {
    let length = header(head, "content-length").and_then(|length| length.parse().ok());
    let mut body = vec![0; length.unwrap_or(0)];
    reader.read_exact(&mut body).await.map(drop)
}

/// Runs the test named `test` (its full path: `module::tests::name` for a
/// unit test) of the running test binary again, in a child process whose
/// environment has `removed` unset and `set` set (a name in both is set), and
/// fails with what the child printed if it fails. What the child wrote to its
/// standard output comes back.
pub async fn run_again(
    test: &str,
    set: &[(&str, OsString)],
    removed: &[&str],
) -> Result<String, TestError> {
    let mut child = std::process::Command::new(std::env::current_exe()?);
    child.args([test, "--exact", "--nocapture", "--test-threads", "1"]);
    for name in removed {
        child.env_remove(name);
    }
    for (name, value) in set {
        child.env(name, value);
    }
    let output = tokio::time::timeout(
        Duration::from_secs(120),
        tokio::task::spawn_blocking(move || child.output()),
    )
    .await???;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    if !output.status.success() {
        return Err(format!(
            "the child failed:\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    // A name no test has runs none, and succeeds.
    if !stdout.contains("1 passed") {
        return Err(format!("the child ran no test named {test}:\n{stdout}").into());
    }
    Ok(stdout)
}

/// Set in the children of [`run_behind_a_proxy`].
const BEHIND_A_PROXY: &str = "OU_TEST_IS_BEHIND_A_PROXY";

/// The user name and the password the proxy of [`run_behind_a_proxy`] asks for.
const PROXY_SIGN_IN: &str = "us@er:p@ss:word";

/// Whether this process is a child of [`run_behind_a_proxy`], and is to make the requests.
pub fn is_behind_a_proxy() -> bool {
    std::env::var_os(BEHIND_A_PROXY).is_some()
}

/// Runs the test named `test` again (see [`run_again`]) in a child process whose `HTTPS_PROXY`
/// and `HTTP_PROXY` name a proxy by its host name, with a user name and a password that hold an
/// "@" and a ":". What the proxy was asked for comes back: "CONNECT hooks.example.com:443" of an
/// https URL, "POST http://hooks.example.com/alert" of an http one. The proxy refuses the first
/// and answers the second with `{}`.
///
/// `no_proxy` is the child's `NO_PROXY`.
pub async fn run_behind_a_proxy(test: &str, no_proxy: &str) -> Result<Vec<String>, TestError> {
    let settings = [
        ("HTTPS_PROXY", THE_PROXY),
        ("HTTP_PROXY", THE_PROXY),
        ("NO_PROXY", no_proxy),
    ];
    let (asked, _) = run_behind_a_proxy_set_as(test, &settings).await?;
    Ok(asked)
}

/// Stands for the proxy's address in the settings of [`run_behind_a_proxy_set_as`].
pub const THE_PROXY: &str = "the proxy";

/// The same with `settings` as the child's, which name the proxy as [`THE_PROXY`]. What the child
/// printed comes back too.
pub async fn run_behind_a_proxy_set_as(
    test: &str,
    settings: &[(&'static str, &str)],
) -> Result<(Vec<String>, String), TestError> {
    let proxy = TcpListener::bind("127.0.0.1:0").await?;
    // `localhost` is a name to look up that needs no DNS server.
    let address = format!(
        "http://us%40er:p%40ss%3Aword@localhost:{}",
        proxy.local_addr()?.port()
    );
    let mut set: Vec<(&str, OsString)> = vec![(BEHIND_A_PROXY, "yes".into())];
    for (name, value) in settings {
        let is_the_proxy = *value == THE_PROXY;
        set.push((name, if is_the_proxy { &address } else { *value }.into()));
    }
    let asked = Arc::new(Mutex::new(Vec::new()));
    let heard = Arc::clone(&asked);
    let serving = tokio::spawn(async move {
        while let Ok((mut connection, _)) = proxy.accept().await {
            let _ = answer_as_a_proxy(&mut connection, &heard).await;
        }
    });
    let unset = [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
        "NO_PROXY",
        "no_proxy",
    ];
    let ran = run_again(test, &set, &unset).await;
    serving.abort();
    let printed = ran?;
    let asked = std::mem::take(&mut *asked.lock());
    Ok((asked, printed))
}

/// What the proxy of [`run_behind_a_proxy`] answers to a request that asks it for a page.
const THE_PROXYS_ANSWER: &str = "{}";

/// Which of `hosts` a client of `builder` asks directly, in a process that is behind the proxy of
/// [`run_behind_a_proxy`]. Every name among them leads to a server of the test's.
pub async fn asked_directly<'a>(
    builder: ClientBuilder,
    hosts: &[&'a str],
) -> Result<Vec<&'a str>, TestError> {
    let server = CalledServer::answering(r#"{"asked":"directly"}"#).await?;
    let client = hosts
        .iter()
        .fold(builder, |builder, host| {
            builder.resolve(host, server.address)
        })
        .build()?;
    let mut directly = Vec::new();
    for host in hosts {
        let url = Url::parse(&format!("http://{host}/"))?;
        let is_a_name = url.domain().is_some();
        match client.get(url).send().await {
            Ok(answer) => {
                if answer.text().await? != THE_PROXYS_ANSWER {
                    directly.push(*host);
                }
            }
            // The test has no server at an address.
            Err(error) if is_a_name => return Err(error.into()),
            Err(_) => directly.push(*host),
        }
    }
    Ok(directly)
}

/// A `NO_PROXY` with an entry of every form, and commas and spaces between them.
const EVERY_FORM_OF_NO_PROXY: &str = "name.example,.ending.example, *.star.example  \
    port.example:80\tother-port.example:8443 224.0.0.0/4";
/// The hosts it names, each by another entry. Connecting to the address fails at once.
const NAMED: [&str; 5] = [
    "oneuptime.name.example",
    "oneuptime.ending.example",
    "oneuptime.star.example",
    "port.example",
    "224.0.0.7",
];
/// Hosts it does not name, each like one that it does.
const NOT_NAMED: [&str; 5] = [
    "oneuptimename.example",
    "name.example.net",
    "star.example",
    "other-port.example",
    "198.51.100.7",
];

/// All of the test `test` of a program that a customer runs beside OneUptime: each of its
/// `clients` asks the hosts `NO_PROXY` names directly, whatever form their entry has, and the
/// proxy for every other host.
pub async fn goes_by_no_proxy(
    test: &str,
    clients: impl FnOnce() -> Result<Vec<ClientBuilder>, TestError>,
) -> Result<(), TestError> {
    if !is_behind_a_proxy() {
        return run_behind_a_proxy(test, EVERY_FORM_OF_NO_PROXY)
            .await
            .map(drop);
    }
    let hosts = [&NAMED[..], &NOT_NAMED].concat();
    for client in clients()? {
        let directly = asked_directly(client, &hosts).await?;
        if directly != NAMED {
            return Err(format!("asked directly: {directly:?}, in place of {NAMED:?}").into());
        }
    }
    Ok(())
}

/// Reads the one request of a connection to the proxy, keeps what it asks for in `asked`, and
/// answers it.
async fn answer_as_a_proxy(
    connection: &mut TcpStream,
    asked: &Mutex<Vec<String>>,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(connection);
    let (mut request, head) = read_head(&mut reader).await?;
    let signed_in = format!("Basic {}", STANDARD.encode(PROXY_SIGN_IN));
    if header(&head, "proxy-authorization") != Some(signed_in.as_str()) {
        request.push_str(" (without the proxy's user name and password)");
    }
    let answer = if request.starts_with("CONNECT ") {
        "HTTP/1.1 502 Bad Gateway\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_string()
    } else {
        format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{THE_PROXYS_ANSWER}",
            THE_PROXYS_ANSWER.len()
        )
    };
    asked.lock().push(request);
    read_body(&mut reader, &head).await?;
    reader.get_mut().write_all(answer.as_bytes()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Set in the child: whether it passes.
    const CHILD_PASSES: &str = "OU_HTTP_KIT_RUN_AGAIN_CHILD_PASSES";

    #[tokio::test]
    async fn a_test_run_again_passes_or_fails_as_its_child_does() -> Result<(), TestError> {
        match std::env::var(CHILD_PASSES).as_deref() {
            Ok("yes") => {
                println!("the child passed");
                return Ok(());
            }
            Ok(_) => return Err("the child failed as asked".into()),
            Err(_) => {}
        }
        let test = "testing::tests::a_test_run_again_passes_or_fails_as_its_child_does";
        let passed = run_again(
            test,
            &[(CHILD_PASSES, "yes".into())],
            &["NODE_EXTRA_CA_CERTS"],
        )
        .await?;
        assert!(passed.contains("the child passed"), "{passed}");

        let failed = run_again(test, &[(CHILD_PASSES, "no".into())], &[])
            .await
            .err()
            .ok_or("the child passed")?
            .to_string();
        assert!(failed.starts_with("the child failed:\n"), "{failed}");
        assert!(failed.contains("the child failed as asked"), "{failed}");

        let unnamed = "testing::tests::no_test_has_this_name";
        let ran_none = run_again(unnamed, &[], &[])
            .await
            .err()
            .ok_or("a test ran")?
            .to_string();
        let expected = format!("the child ran no test named {unnamed}:\n");
        assert!(ran_none.starts_with(&expected), "{ran_none}");

        assert_eq!(format!("{:?}", TestCa::new("Shown")?), "TestCa { .. }");
        Ok(())
    }
}
