//! A listener that cannot take a connection yet.

use rustix::process::{getrlimit, setrlimit, Resource, Rlimit};
use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::process::Command;
use tokio::net::TcpListener;

/// Set in the process that a test with a [`FailingListener`] has to itself.
const ALONE: &str = "OU_TEST_RUNS_ALONE";

/// What keeps a [`TcpListener`] of 127.0.0.1 from taking the connection that waits for it: the
/// test's process may open no more files until [`FailingListener::recovers`].
#[derive(Debug)]
pub struct FailingListener {
    address: SocketAddr,
    former: Rlimit,
    _waiting: TcpStream,
}

impl FailingListener {
    /// It, and the listener, for what is to go on after such a failure. The limit is the whole
    /// process's, and `cargo test` runs other tests in it. So the calling test runs once more, in
    /// a process of its own, and ends here once it has passed there: [`or_skip!`](crate::or_skip)
    /// takes the `None`.
    pub fn new() -> io::Result<Option<(Self, TcpListener)>> {
        let thread = std::thread::current();
        // Tests that run side by side have threads of their names. One by one, they run on the
        // main thread.
        let test = thread.name().filter(|name| *name != "main");
        if let Some(test) = test.filter(|_| std::env::var_os(ALONE).is_none()) {
            return run_alone(test).map(|()| None);
        }
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let address = listener.local_addr()?;
        let waiting = TcpStream::connect(address)?;
        listener.set_nonblocking(true)?;
        let listener = TcpListener::from_std(listener)?;
        let former = getrlimit(Resource::Nofile);
        let none = Rlimit {
            current: Some(0),
            ..former
        };
        setrlimit(Resource::Nofile, none)?;
        let failing = Self {
            address,
            former,
            _waiting: waiting,
        };
        Ok(Some((failing, listener)))
    }

    /// From now on the listener takes connections, the one that waited first. Where to reach it.
    pub fn recovers(self) -> io::Result<SocketAddr> {
        setrlimit(Resource::Nofile, self.former)?;
        Ok(self.address)
    }
}

/// Runs the test named `test` in a process of its own. If it fails there, the error is what it
/// said.
fn run_alone(test: &str) -> io::Result<()> {
    let ran = Command::new(std::env::current_exe()?)
        .args([test, "--exact", "--nocapture"])
        .env(ALONE, "1")
        .output()?;
    let said = String::from_utf8_lossy(&ran.stdout);
    // A name that no test has runs none, and succeeds.
    if ran.status.success() && said.contains("1 passed") {
        return Ok(());
    }
    let why = String::from_utf8_lossy(&ran.stderr);
    Err(io::Error::other(format!(
        "{test} in a process of its own:\n{said}\n{why}"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::time::timeout;

    #[tokio::test]
    async fn it_fails_until_it_recovers() -> io::Result<()> {
        let (failing, listener) = crate::or_skip!(FailingListener::new()?);
        assert!(listener.accept().await.is_err());
        assert!(listener.accept().await.is_err());

        let address = failing.recovers()?;
        listener.accept().await?;
        let client = tokio::net::TcpStream::connect(address).await?;
        let (_, peer) = listener.accept().await?;
        assert_eq!(peer, client.local_addr()?);
        // It waits for the next one as any listener does.
        let next = timeout(Duration::from_millis(50), listener.accept()).await;
        assert!(next.is_err());
        Ok(())
    }

    #[test]
    fn a_test_that_does_not_pass_alone_fails() {
        let refused = run_alone("no_such_test").map_err(|error| error.to_string());
        assert!(
            matches!(&refused, Err(why) if why.contains("0 passed")),
            "{refused:?}"
        );
    }
}
