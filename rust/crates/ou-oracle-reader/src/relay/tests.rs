use super::*;
use crate::packet::{ACCEPT, ANEW, REDIRECT, REFUSE, RESEND};
use async_trait::async_trait;
use ou_tls::testing::{self, Certificate, Server, Speaks, SslContext, TestError, Wanted};
use std::sync::Arc;
use tokio::io::{copy, split, AsyncReadExt};
use tokio::task::spawn_blocking;

type TestResult = Result<(), TestError>;

/// Long enough for whatever happens on this machine.
const ENOUGH: Duration = Duration::from_secs(20);

/// What a listener does with a client that has said what it wants.
#[derive(Clone)]
enum Says {
    /// Accepts it, and sends back whatever it sends then.
    Accepts,
    /// Refuses it, as for a service it does not know.
    Refuses,
    /// Sends it on, in these words.
    SendsOn(String),
    /// Has it say the same again, after TLS from the beginning if `is_anew`.
    Again {
        is_anew: bool,
    },
    /// Something that is no answer of a listener.
    Nonsense,
    Nothing,
    HangsUp,
}

/// What a client said: whether it was sent on by another listener, and what it wants.
type Heard = Arc<Mutex<Vec<(bool, String)>>>;

struct FakeListener {
    server: Server,
    heard: Heard,
}

impl FakeListener {
    /// Listens on this machine, and says these things to every client, the last of them again and
    /// again.
    async fn start(says: &[Says], tls: Option<SslContext>) -> Result<Self, TestError> {
        let heard = Heard::default();
        let (says, hears): (Arc<[Says]>, _) = (says.into(), Arc::clone(&heard));
        let server = Server::start(move |stream| {
            let (says, tls, heard) = (Arc::clone(&says), tls.clone(), Arc::clone(&hears));
            async move {
                // A client that goes is no failure of the listener.
                let _ = serve(stream, &says, tls, &heard).await;
            }
        });
        Ok(Self {
            server: server.await?,
            heard,
        })
    }

    fn port(&self) -> u16 {
        self.server.port()
    }

    fn heard(&self) -> Vec<(bool, String)> {
        self.heard.lock().clone()
    }

    /// The words that send a client on to it at `host`, to want `wants` there.
    fn at(&self, protocol: &str, host: &str, wants: &str) -> Says {
        let port = self.port();
        Says::SendsOn(format!(
            "(ADDRESS=(PROTOCOL={protocol})(HOST={host})(PORT={port}))\0{wants}"
        ))
    }
}

async fn serve(
    mut stream: TcpStream,
    says: &[Says],
    tls: Option<SslContext>,
    heard: &Heard,
) -> TestResult {
    let mut says = says.iter().chain(says.last().into_iter().cycle());
    loop {
        let mut over_tls;
        let mut plain;
        let connection: &mut dyn Connection = match &tls {
            Some(tls) => {
                over_tls = testing::accept(tls, &mut stream).await?;
                &mut over_tls
            }
            None => {
                plain = &mut stream;
                &mut plain
            }
        };
        if !converse(connection, &mut says, heard).await? {
            return Ok(());
        }
    }
}

/// Answers a client until TLS is to begin anew, or all is said.
async fn converse(
    mut connection: &mut dyn Connection,
    says: &mut (impl Iterator<Item = &Says> + Send),
    heard: &Heard,
) -> Result<bool, TestError> {
    loop {
        let mut first = [0; 8];
        connection.read_exact(&mut first).await?;
        let is_sent_on = first[5] == 4;
        let mut whole = first.as_slice().chain(&mut connection);
        let wants = Connect::read(&mut whole).await?.wants;
        heard.lock().push((is_sent_on, wants));
        let (kind, flags, body) = match says.next() {
            Some(Says::Accepts) => (ACCEPT, 0, vec![1, 0x3e]),
            Some(Says::Refuses) => {
                let why = b"(DESCRIPTION=(ERR=12514)(VSNNUM=318767104))";
                let length = u8::try_from(why.len())?;
                (REFUSE, 0, [&[0, 0, 0, length], why.as_slice()].concat())
            }
            Some(Says::SendsOn(words)) => {
                let length = u16::try_from(words.len())?.to_be_bytes();
                (REDIRECT, 0, [&length, words.as_bytes()].concat())
            }
            Some(Says::Again { is_anew }) => (RESEND, if *is_anew { ANEW } else { 0 }, Vec::new()),
            Some(Says::Nonsense) => (b'H', 0, b"TTP".to_vec()),
            Some(Says::Nothing) => {
                tokio::time::sleep(ENOUGH).await;
                return Ok(false);
            }
            Some(Says::HangsUp) | None => return Ok(false),
        };
        let answer = Packet { kind, flags, body };
        connection.write_all(&answer.bytes()?).await?;
        connection.flush().await?;
        match (kind, flags) {
            (ACCEPT, _) => {
                let (mut from, mut to) = split(connection);
                copy(&mut from, &mut to).await?;
                return Ok(false);
            }
            (RESEND, ANEW) => return Ok(true),
            _ => {}
        }
    }
}

/// Every host named `db...` or `node...` is this machine, and no other may be connected to.
#[derive(Default)]
struct ThisMachine {
    asked: Mutex<Vec<String>>,
}

#[async_trait]
impl Hosts for ThisMachine {
    async fn addresses(&self, host: &str, _port: u16) -> Result<Vec<IpAddr>, String> {
        self.asked.lock().push(host.to_string());
        if host.starts_with("db") || host.starts_with("node") {
            return Ok(vec![Ipv4Addr::LOCALHOST.into()]);
        }
        Err(format!("Database host {host} is not allowed."))
    }
}

/// A client that says what it wants as the driver does, and is accepted.
async fn accepted(descriptor: &str) -> Result<TcpStream, String> {
    let place = ConnectString::read(descriptor)?;
    let first = place.addresses().next().ok_or("no address")?;
    let connecting = async {
        let mut stream = TcpStream::connect((first.host.as_str(), first.port)).await?;
        let wants = Connect::asking_for(descriptor);
        stream.write_all(&wants.bytes()?).await?;
        let answer = Packet::read(&mut stream).await?;
        io::Result::Ok((stream, answer.kind))
    };
    match connecting.await {
        Ok((stream, ACCEPT)) => Ok(stream),
        other => Err(format!("not accepted: {other:?}")),
    }
}

/// Whether what the client says is sent back to it.
async fn is_answered(client: &mut TcpStream) -> bool {
    let mut answer = [0; 5];
    let sent = client.write_all(b"hello").await;
    sent.is_ok() && client.read_exact(&mut answer).await.is_ok() && &answer == b"hello"
}

/// Takes a client on to `place`: whether it was accepted and answered.
async fn carried(place: &str, hosts: &dyn Hosts) -> Result<(), String> {
    let relay = Relay::start(&ConnectString::read(place)?, hosts).await?;
    let descriptor = relay.descriptor().to_string();
    let mut client = None;
    let signed_in = async {
        client = Some(accepted(&descriptor).await?);
        Ok(())
    };
    let carried = relay.carry(signed_in, hosts, ENOUGH).await?;
    let mut client = client.ok_or("no client")?;
    if !is_answered(&mut client).await {
        return Err("not answered".to_string());
    }
    drop(carried);
    if is_answered(&mut client).await {
        return Err("still answered when nobody keeps it".to_string());
    }
    Ok(())
}

/// What the driver says when it signs in at `place`.
async fn driver_at(place: &str, hosts: &dyn Hosts, limit: Duration) -> Result<String, TestError> {
    let relay = Relay::start(&ConnectString::read(place)?, hosts).await?;
    let config = oracledb::Config::default()
        .set_credentials("reader", "secret")
        .set_connect_string(relay.descriptor())?;
    let signing_in = spawn_blocking(move || match oracledb::connect(config) {
        Ok(_) => Ok(()),
        Err(why) => Err(why.to_string()),
    });
    let signed_in = async { signing_in.await.map_err(|error| error.to_string())? };
    let carried = relay.carry(signed_in, hosts, limit).await;
    Ok(carried.err().ok_or("signed in")?)
}

#[tokio::test]
async fn a_client_is_taken_on_to_the_address_that_is_named() -> TestResult {
    let database = FakeListener::start(&[Says::Again { is_anew: false }, Says::Accepts], None);
    let database = database.await?;
    let port = database.port();
    let hosts = ThisMachine::default();
    carried(&format!("db.example.com:{port}/ORCL"), &hosts).await?;
    assert_eq!(*hosts.asked.lock(), ["db.example.com"]);
    let heard = database.heard();
    // It is asked to say it again.
    assert_eq!(heard.len(), 2);
    assert_eq!(heard[0], heard[1]);
    let (is_sent_on, wants) = &heard[0];
    assert!(!is_sent_on);
    let named = format!("(ADDRESS=(PROTOCOL=tcp)(HOST=db.example.com)(PORT={port}))");
    assert!(
        wants.contains(&named) && !wants.contains("127.0.0.1"),
        "{wants}"
    );
    Ok(())
}

#[tokio::test]
async fn where_a_listener_sends_a_client_on_its_host_is_asked_for_too() -> TestResult {
    let last = FakeListener::start(&[Says::Accepts], None).await?;
    // The second has nothing to say of what the client is to want.
    let on = format!(
        "(DESCRIPTION=(ADDRESS=(PROTOCOL=TCP)(HOST=NODE2.example.com)(PORT={})))",
        last.port()
    );
    let second = FakeListener::start(&[Says::SendsOn(on)], None).await?;
    let wants = "(DESCRIPTION=(CONNECT_DATA=(SERVICE_NAME=ORCL)(INSTANCE_NAME=orcl1)))";
    let first = second.at("TCP", "node1.example.com", wants);
    let first = FakeListener::start(&[first], None).await?;
    let hosts = ThisMachine::default();
    carried(&format!("db.example.com:{}/ORCL", first.port()), &hosts).await?;
    let asked = ["db.example.com", "node1.example.com", "node2.example.com"];
    assert_eq!(*hosts.asked.lock(), asked);
    assert_eq!(second.heard(), [(true, wants.to_string())]);
    assert_eq!(last.heard(), [(true, wants.to_string())]);
    Ok(())
}

#[tokio::test]
async fn a_host_that_may_not_be_connected_to_is_not() -> TestResult {
    let apart = FakeListener::start(&[Says::Accepts], None).await?;
    let hosts = ThisMachine::default();
    // Named itself, by its name or its address.
    for host in ["apart.example.com", "127.0.0.1", "[::1]", "localhost"] {
        let place = format!("{host}:{}/ORCL", apart.port());
        let why = carried(&place, &hosts).await.err().unwrap_or_default();
        assert!(why.contains("is not allowed"), "{host}: {why}");
    }
    // Named by a listener that may be connected to.
    for host in ["apart.example.com", "127.0.0.1", "::1", "localhost"] {
        let says = apart.at("tcp", host, "(DESCRIPTION=)");
        let first = FakeListener::start(&[says], None).await?;
        let place = format!("db.example.com:{}/ORCL", first.port());
        let why = carried(&place, &hosts).await.err().unwrap_or_default();
        let sent_on = "sent the connection on. Database host";
        assert!(
            why.contains(sent_on) && why.ends_with("is not allowed."),
            "{host}: {why}"
        );
        assert_eq!(first.heard().len(), 1);
    }
    assert!(apart.heard().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_listener_that_does_not_answer_as_one_is_an_error() -> TestResult {
    let hosts = ThisMachine::default();
    for (says, why) in [
        (
            Says::Again { is_anew: false },
            "neither accepted nor refused",
        ),
        (Says::Nonsense, "is no Oracle listener"),
        (Says::HangsUp, "hung up"),
        (
            Says::SendsOn("node1.example.com:1521".to_string()),
            "cannot be used",
        ),
        (
            Says::SendsOn("(ADDRESS=(PORT=1521))".to_string()),
            "cannot be used",
        ),
        (
            Says::SendsOn("(ADDRESS=(PROTOCOL=IPC)(KEY=EXTPROC))".to_string()),
            "cannot be used",
        ),
    ] {
        let listener = FakeListener::start(&[says], None).await?;
        let place = format!("db.example.com:{}/ORCL", listener.port());
        let said = carried(&place, &hosts).await.err().unwrap_or_default();
        assert!(said.contains(why), "{said}");
        assert!(listener.heard().len() <= MAX_ANSWERS);
    }

    // One that sends its client on to itself.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    let says = [Says::SendsOn(format!(
        "(ADDRESS=(PROTOCOL=TCP)(HOST=db.example.com)(PORT={port}))\0(A=b)"
    ))];
    let circle = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let _ = serve(stream, &says, None, &Heard::default()).await;
        }
    });
    let said = carried(&format!("db.example.com:{port}/ORCL"), &hosts).await;
    circle.abort();
    let said = said.err().unwrap_or_default();
    assert!(said.contains("neither accepted nor refused"), "{said}");
    Ok(())
}

#[tokio::test]
async fn the_driver_goes_on_to_the_next_address_and_says_where_it_was_refused() -> TestResult {
    let hosts = ThisMachine::default();
    let closed = std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port();
    let refuses = FakeListener::start(&[Says::Refuses], None).await?;
    let port = refuses.port();
    let refused = format!("host \"db2.example.com\" port {port}");
    for place in [
        format!("db1.example.com:{closed},db2.example.com:{port}/ORCL"),
        format!("db1.example.com:{closed};db2.example.com:{port}/ORCL"),
        // The first may not be connected to.
        format!("apart.example.com:{port},db2.example.com:{port}/ORCL"),
    ] {
        let said = driver_at(&place, &hosts, ENOUGH).await?;
        assert!(said.contains(&refused) && said.contains("ORCL"), "{said}");
        assert!(!said.contains("127.0.0.1"), "{said}");
    }
    assert_eq!(refuses.heard().len(), 3);

    // The last one's trouble is told, where none lets the driver know why.
    let silent = FakeListener::start(&[Says::Nothing], None).await?;
    let place = format!(
        "db1.example.com:{closed},db2.example.com:{}/ORCL",
        silent.port()
    );
    let said = driver_at(&place, &hosts, Duration::from_millis(300)).await?;
    let late = format!("db2.example.com:{} did not answer in time", silent.port());
    assert!(said.contains(&late), "{said}");
    let place = format!("db1.example.com:{closed}/ORCL");
    let said = driver_at(&place, &hosts, Duration::from_secs(5)).await?;
    let unreached = format!("db1.example.com:{closed} could not be reached");
    assert!(said.contains(&unreached), "{said}");
    Ok(())
}

/// A certificate that `authority` signs for the server named `name`.
fn certificate(authority: &Certificate, name: &'static str) -> Result<Certificate, TestError> {
    let names: &'static [&'static str] = match name {
        "db.example.com" => &["db.example.com"],
        _ => &["other.example.com"],
    };
    authority.sign(Wanted {
        common_name: name,
        names,
        ..Wanted::default()
    })
}

/// A folder with a wallet that says `pem`.
fn wallet_of(pem: &[String]) -> Result<tempfile::TempDir, TestError> {
    let folder = tempfile::tempdir()?;
    std::fs::write(folder.path().join(WALLET), pem.concat())?;
    Ok(folder)
}

#[tokio::test]
async fn a_databases_certificate_is_checked_as_the_connect_string_asks() -> TestResult {
    let hosts = ThisMachine::default();
    let authority = Certificate::self_signed(Wanted::authority("Example CA"))?;
    let named = certificate(&authority, "db.example.com")?;
    let other = certificate(&authority, "other.example.com")?;
    let own = Certificate::self_signed(Wanted {
        names: &["db.example.com"],
        ..Wanted::default()
    })?;
    let trusting = wallet_of(&[authority.pem()?])?;
    let trusting = format!("wallet_location={}", trusting.path().display());
    let nowhere = "wallet_location=/nonexistent/wallet".to_string();
    let with = |more: &str| format!("{trusting}&{more}");
    for (shown, asked, refused) in [
        (&named, trusting.clone(), None),
        (&other, trusting.clone(), Some("failed")),
        (&other, with("ssl_server_dn_match=off"), None),
        (
            &other,
            with("ssl_server_cert_dn=cn=other.example.com"),
            None,
        ),
        (
            &named,
            with("ssl_server_cert_dn=CN=other.example.com"),
            Some("is not for"),
        ),
        (
            &named,
            with("ssl_server_cert_dn=CN=db.example.com,O=Ex"),
            Some("is not for"),
        ),
        // Nobody has to be named, but the authority has to be trusted.
        (&own, with("ssl_server_dn_match=no"), Some("failed")),
        (&named, "ssl_server_dn_match=on".to_string(), Some("failed")),
        (&named, nowhere, Some("cannot be used")),
    ] {
        let tls = Speaks::Tls13.server(shown, None)?;
        let listener = FakeListener::start(&[Says::Accepts], Some(tls)).await?;
        let place = format!("tcps://db.example.com:{}/ORCL?{asked}", listener.port());
        let said = carried(&place, &hosts).await;
        match refused {
            None => said.map_err(|why| format!("{asked}: {why}"))?,
            Some(why) => {
                let said = said.err().unwrap_or_default();
                assert!(said.contains(why), "{asked}: {said}");
                assert!(listener.heard().is_empty(), "{asked}");
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_wallets_certificate_is_shown_to_the_database() -> TestResult {
    let hosts = ThisMachine::default();
    let authority = Certificate::self_signed(Wanted::authority("Example CA"))?;
    let shown = certificate(&authority, "db.example.com")?;
    let client = certificate(&authority, "other.example.com")?;
    let trusted = authority.pem()?;
    let own = [client.pem()?, client.key_pem()?, trusted.clone()];
    for (wallet, is_taken) in [(own.as_slice(), true), (&[trusted], false)] {
        let tls = Speaks::Tls12("ECDHE-RSA-AES128-GCM-SHA256").server(&shown, Some(&authority))?;
        let listener = FakeListener::start(&[Says::Accepts], Some(tls)).await?;
        let folder = wallet_of(wallet)?;
        let place = format!(
            "tcps://db.example.com:{}/ORCL?wallet_location={}",
            listener.port(),
            folder.path().display()
        );
        assert_eq!(carried(&place, &hosts).await.is_ok(), is_taken);
    }
    Ok(())
}

#[tokio::test]
async fn tls_begins_anew_and_is_kept_where_a_listener_sends_the_client() -> TestResult {
    let hosts = ThisMachine::default();
    let authority = Certificate::self_signed(Wanted::authority("Example CA"))?;
    // The databases of the cluster share the certificate of its listener.
    let shared = certificate(&authority, "db.example.com")?;
    let tls = |speaks: Speaks| speaks.server(&shared, None);
    let folder = wallet_of(&[authority.pem()?])?;
    let place = |port: u16| {
        let wallet = folder.path().display();
        format!("tcps://db.example.com:{port}/ORCL?wallet_location={wallet}")
    };
    for speaks in [Speaks::Tls13, Speaks::Tls12("ECDHE-RSA-AES128-GCM-SHA256")] {
        let says = [Says::Again { is_anew: true }, Says::Accepts];
        let node = FakeListener::start(&says, Some(tls(speaks)?)).await?;
        let on = node.at("tcps", "node1.example.com", "(DESCRIPTION=)");
        let first = FakeListener::start(&[on], Some(tls(speaks)?)).await?;
        carried(&place(first.port()), &hosts).await?;
        assert_eq!(node.heard().len(), 2);
    }

    // It is not sent on to a place without TLS.
    let plain = FakeListener::start(&[Says::Accepts], None).await?;
    let on = plain.at("tcp", "node1.example.com", "(DESCRIPTION=)");
    let first = FakeListener::start(&[on], Some(tls(Speaks::Tls13)?)).await?;
    let said = carried(&place(first.port()), &hosts).await.err();
    assert!(said.is_some_and(|why| why.contains("cannot be used")));
    assert!(plain.heard().is_empty());
    Ok(())
}
