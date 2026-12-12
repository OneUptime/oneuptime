//! The code-fix backend client against Node's (`packages/Runner/Utils/BackendAPI.ts`,
//! `packages/Runner/Utils/RunnerAPIRequest.ts`, `packages/Common/Utils/SameServerRedirect.ts`).

use ou_runbook::is_same_server_redirect;
use url::Url;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn stays(from: &str, to: &str) -> Result<bool, url::ParseError> {
    Ok(is_same_server_redirect(
        &Url::parse(from)?,
        &Url::parse(to)?,
    ))
}

#[test]
fn a_redirect_stays_on_the_server_it_was_sent_to() -> TestResult {
    // The same address, whatever the case of its host or a spelled-out default port.
    assert!(stays(
        "https://oneuptime.com/api/a",
        "https://ONEUPTIME.COM:443/api/b"
    )?);
    assert!(stays(
        "http://10.0.0.5:3000/a",
        "http://10.0.0.5:3000/b?x=1"
    )?);
    // http moved to https on the default ports: what a TLS front door answers plain HTTP with.
    assert!(stays(
        "http://oneuptime.com/api/a",
        "https://oneuptime.com/api/a"
    )?);
    assert!(stays(
        "http://oneuptime.com:80/api/a",
        "https://oneuptime.com:443/api/a"
    )?);
    // Not on another port, nor down from https to http.
    assert!(!stays(
        "http://oneuptime.com:8080/a",
        "https://oneuptime.com:8080/a"
    )?);
    assert!(!stays(
        "http://oneuptime.com/a",
        "https://oneuptime.com:8443/a"
    )?);
    assert!(!stays("https://oneuptime.com/a", "http://oneuptime.com/a")?);
    assert!(!stays("http://10.0.0.5:3000/a", "http://10.0.0.5:3001/a")?);
    // Never to another host.
    assert!(!stays(
        "https://oneuptime.com/a",
        "https://evil.example/steal"
    )?);
    // Never to an address that names a user: the key would go with the user's name.
    assert!(!stays(
        "https://oneuptime.com/a",
        "https://someone@oneuptime.com/a"
    )?);
    assert!(!stays(
        "https://oneuptime.com/a",
        "https://someone:pw@oneuptime.com/a"
    )?);
    assert!(!stays(
        "https://oneuptime.com/a",
        "https://:pw@oneuptime.com/a"
    )?);
    // Only http and https are servers a request may be redirected on.
    assert!(!stays("ftp://oneuptime.com/a", "ftp://oneuptime.com/b")?);
    assert!(!stays("https://oneuptime.com/a", "ftp://oneuptime.com/a")?);
    assert!(!stays("data:text/plain,a", "data:text/plain,b")?);
    Ok(())
}
