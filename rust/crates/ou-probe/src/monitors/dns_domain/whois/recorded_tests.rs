//! Whole lookups against servers that say what IANA, the registries and a registrar were
//! recorded to say (`tests/fixtures/whois_answers.txt`). No test asks a registry.

use super::super::domain_lookup::DomainLookupFailure;
use super::{query_whois_with_referrals_with_policy, WhoisPortPolicy};
use crate::test_support::loopback_ssrf_policy;
use crate::wire::{DomainLookupMethod, DomainMonitorResponse};
use parking_lot::Mutex;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type BoxError = Box<dyn std::error::Error>;
type TestResult = Result<(), BoxError>;
type Looked = Result<DomainMonitorResponse, DomainLookupFailure>;

const ANSWERS: &str = include_str!("../../../../tests/fixtures/whois_answers.txt");

/// The sections of [`ANSWERS`] in their order: title and text.
fn sections() -> impl Iterator<Item = (&'static str, &'static str)> {
    ANSWERS
        .split("\n@@@ ")
        .skip(1)
        .filter_map(|section| section.split_once('\n'))
}

/// The recorded answer with this title, such as `iana io` or `registered google.io`.
fn recorded(title: &str) -> Result<&'static str, String> {
    sections()
        .find(|(name, _)| *name == title)
        .map(|(_, text)| text)
        .ok_or_else(|| format!("nothing recorded as {title:?}"))
}

/// A WHOIS server that gives `answer` to every question, and the questions it was asked.
async fn serve(answer: &str) -> std::io::Result<(SocketAddr, Arc<Mutex<Vec<String>>>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let asked = Arc::new(Mutex::new(Vec::new()));
    let questions = Arc::clone(&asked);
    // Lines end as they do on the wire.
    let answer = answer.replace('\n', "\r\n");
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut question = [0u8; 512];
            let read = stream.read(&mut question).await.unwrap_or(0);
            let question = String::from_utf8_lossy(&question[..read]).into_owned();
            questions.lock().push(question);
            let _ = stream.write_all(answer.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });
    Ok((address, asked))
}

/// Looks `domain` up at an IANA that says `iana`.
async fn look_up(domain: &str, iana: &str, timeout: Duration) -> Result<Looked, BoxError> {
    let (iana, _) = serve(iana).await?;
    Ok(query_whois_with_referrals_with_policy(
        domain,
        &iana.to_string(),
        timeout,
        &loopback_ssrf_policy(),
        None,
        WhoisPortPolicy::AllowEphemeralAll,
    )
    .await)
}

/// Looks `domain` up at a registry that says `answer`, and whose server the recorded answer of
/// IANA about .io names. Returns what the registry was asked, too.
async fn look_up_at(domain: &str, answer: &str) -> Result<(Looked, Vec<String>), BoxError> {
    let (registry, asked) = serve(answer).await?;
    let iana = recorded("iana io")?.replace("whois.nic.io", &registry.to_string());
    let looked = look_up(domain, &iana, Duration::from_secs(2)).await?;
    let asked = asked.lock().clone();
    Ok((looked, asked))
}

/// What a lookup came to, as the `facts` of the recorded answers tell it.
fn told(looked: &Looked) -> String {
    let record = match looked {
        Ok(record) => record,
        Err(failure) => return failure.message.clone(),
    };
    let listed = |list: &Option<Vec<String>>| list.as_ref().map(|items| items.join(", "));
    let facts = [
        ("registrar", record.registrar.clone()),
        ("page", record.registrar_url.clone()),
        ("created", record.created_date.clone()),
        ("updated", record.updated_date.clone()),
        ("expires", record.expires_date.clone()),
        ("name servers", listed(&record.name_servers)),
        ("status", listed(&record.domain_status)),
        ("dnssec", record.dnssec.clone()),
    ];
    let lines = facts
        .into_iter()
        .filter_map(|(name, value)| Some(format!("{name}: {}", value?)));
    lines.collect::<Vec<_>>().join("\n")
}

#[tokio::test]
async fn every_recorded_answer_is_read_right() -> TestResult {
    let mut endings = 0;
    let mut sections = sections().filter(|(title, _)| !title.starts_with("iana "));
    while let (Some((title, answer)), Some((facts, expected))) = (sections.next(), sections.next())
    {
        assert_eq!(facts, "facts", "the facts of {title:?} are missing");
        // The server of the registrar that some registries name is not asked here.
        let answer = answer.replace("Registrar WHOIS Server:", "Registrar's Server:");
        let (_, domain) = title.split_once(' ').ok_or("a title without a domain")?;
        // IANA is the registry of .int, and answers for it itself.
        let looked = if domain.ends_with(".int") {
            look_up(domain, &answer, Duration::from_secs(2)).await?
        } else {
            look_up_at(domain, &answer).await?.0
        };
        assert_eq!(told(&looked), expected.trim_end(), "{title}");
        match looked {
            Ok(record) => {
                assert!(
                    title.starts_with("registered "),
                    "{title} is said to be registered"
                );
                assert!(record.is_online);
                assert_eq!(record.domain_name, domain);
                assert_eq!(record.lookup_method, Some(DomainLookupMethod::Whois));
            }
            // An answer that says the domain is free has shown that the network works.
            Err(failure) => {
                let is_free = failure.message.contains("is not registered (");
                assert_eq!(failure.is_retryable, !is_free, "{title}");
                assert!(!failure.is_timeout);
            }
        }
        endings += 1;
    }
    assert!(endings > 130, "only {endings} answers were read");
    Ok(())
}

/// Nothing that IANA says of an ending is a fact about a domain: not when the registry says
/// nothing (.ch turns every question away), and not when IANA knows no server to ask.
#[tokio::test]
async fn what_iana_says_of_an_ending_is_no_fact_about_a_domain() -> TestResult {
    let (looked, _) = look_up_at("google.ch", recorded("registered google.ch")?).await?;
    let failure = looked.err().ok_or("a refusal is no registration")?;
    assert_eq!(
        failure.message,
        "The WHOIS server for google.ch answered without any registration data. The TLD's WHOIS service may be unavailable, rate limiting, or no longer supported - try the RDAP or Auto lookup method."
    );
    assert!(failure.is_retryable);

    let timeout = Duration::from_secs(2);
    let gr = look_up("google.gr", recorded("iana gr")?, timeout).await?;
    let failure = gr.err().ok_or("IANA's record of .gr is no registration")?;
    assert_eq!(
        failure.message,
        "No WHOIS server is published for .gr in the IANA root zone database, so its registry cannot be asked about google.gr."
    );
    assert!(!failure.is_retryable);

    let unknown = "% IANA WHOIS server\n% This query returned 0 objects.\n";
    let unknown = look_up("example.invalid", unknown, timeout).await?;
    let failure = unknown.err().ok_or("there is no such ending")?;
    assert!(failure
        .message
        .starts_with("No WHOIS server is published for .invalid in"));

    // IANA itself may turn the question away.
    let refusal = "% Too many queries, try again later.\n";
    let refused = look_up("example.io", refusal, timeout).await?;
    let failure = refused.err().ok_or("a refusal is no registration")?;
    assert!(failure
        .message
        .contains("answered without any registration data"));
    assert!(failure.is_retryable);
    Ok(())
}

/// A registry that wants its question in a form of its own gets it so, and all others the name.
#[tokio::test]
async fn a_registry_is_asked_in_its_own_form() -> TestResult {
    for (domain, question) in [
        ("example.de", "-T dn,ace example.de\r\n"),
        ("example.jp", "example.jp/e\r\n"),
        ("example.com", "DOMAIN example.com\r\n"),
        ("example.net", "DOMAIN example.net\r\n"),
        (
            "example.dk",
            "--charset=utf-8 --show-handles example.dk\r\n",
        ),
        ("example.no", "-c utf-8 example.no\r\n"),
        ("example.io", "example.io\r\n"),
        ("example.co.jp", "example.co.jp/e\r\n"),
    ] {
        let (_, asked) = look_up_at(domain, "Status: ok\n").await?;
        assert_eq!(asked, [question]);
    }
    Ok(())
}

/// The registrar may add what the registry leaves out, and its own end of the registration goes
/// before the registry's.
#[tokio::test]
async fn a_registrar_adds_to_what_the_registry_says() -> TestResult {
    let registry = "Domain Name: EXAMPLE.COM\n\
                    Registrar WHOIS Server: <registrar>\n\
                    Registrar: Example Registrar Inc.\n\
                    Creation Date: 2020-01-01T00:00:00Z\n\
                    Registry Expiry Date: 2028-01-01T00:00:00Z\n\
                    Name Server: NS1.EXAMPLE.COM\n\
                    Domain Status: clientHold https://icann.org/epp#clientHold\n";
    let registrar = "Registrar: Another Name\n\
                     Registrar URL: https://registrar.example\n\
                     Creation Date: 1999-01-01T00:00:00Z\n\
                     Registrar Registration Expiration Date: 2027-06-01T00:00:00Z\n\
                     Name Server: old.example.net\n\
                     Domain Status: ok\n";
    let (address, asked) = serve(registrar).await?;
    let answer = registry.replace("<registrar>", &address.to_string());
    let (looked, _) = look_up_at("example.com", &answer).await?;
    assert_eq!(
        told(&looked),
        "registrar: Example Registrar Inc.\n\
         page: https://registrar.example\n\
         created: 2020-01-01T00:00:00Z\n\
         expires: 2027-06-01T00:00:00Z\n\
         name servers: ns1.example.com\n\
         status: clientHold"
    );
    assert_eq!(*asked.lock(), ["example.com\r\n"]);

    // A registry that only names the registrar leaves everything to it.
    let thin = format!("Domain Name: EXAMPLE.COM\nWhois Server: {address}\n");
    let (looked, _) = look_up_at("example.com", &thin).await?;
    assert_eq!(
        told(&looked),
        "registrar: Another Name\n\
         page: https://registrar.example\n\
         created: 1999-01-01T00:00:00Z\n\
         expires: 2027-06-01T00:00:00Z\n\
         name servers: old.example.net\n\
         status: ok"
    );
    Ok(())
}

/// Many registrars have shut their WHOIS servers down. The registration stands without them.
#[tokio::test]
async fn a_registrar_whose_server_is_gone_takes_nothing_away() -> TestResult {
    let gone = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
    // Accepts the question and never answers: the lookup goes on without it when its time ends.
    let silent = TcpListener::bind("127.0.0.1:0").await?;
    let (without_record, _) = serve("No match for domain\n").await?;
    for registrar in [
        gone.to_string(),
        silent.local_addr()?.to_string(),
        without_record.to_string(),
        // No server that the probe may ask.
        "169.254.169.254".to_string(),
    ] {
        let answer = format!(
            "Registrar WHOIS Server: {registrar}\n\
             Registrar: Example Registrar Inc.\n\
             Registry Expiry Date: 2028-01-01T00:00:00Z\n"
        );
        let (looked, _) = look_up_at("example.com", &answer).await?;
        assert_eq!(
            told(&looked),
            "registrar: Example Registrar Inc.\nexpires: 2028-01-01T00:00:00Z",
            "{registrar}"
        );
    }
    Ok(())
}
