//! Connections over a stream that is read and written in place, which reqwest, sqlx, fred and
//! tiberius make.

use crate::{client, serving, told, trusting, TestResult};
use ou_tls::testing::{Certificate, Speaks, Wanted, HOST};
use ou_tls::{BlockingStream, Connector, Options, Unfinished};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

/// A stream that is not ready every other time, as one in the hands of tokio is.
#[derive(Debug)]
struct Hesitant {
    stream: TcpStream,
    ready: bool,
}

impl Hesitant {
    fn turn(&mut self) -> io::Result<&mut TcpStream> {
        self.ready = !self.ready;
        match self.ready {
            true => Ok(&mut self.stream),
            false => Err(io::ErrorKind::WouldBlock.into()),
        }
    }
}

impl Read for Hesitant {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.turn()?.read(buf)
    }
}

impl Write for Hesitant {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.turn()?.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

/// The connection, and how often its handshake had to wait.
fn connect(
    client: &Connector,
    address: SocketAddr,
) -> io::Result<(BlockingStream<Hesitant>, usize)> {
    let stream = TcpStream::connect(address)?;
    stream.set_read_timeout(Some(Duration::from_secs(20)))?;
    let stream = Hesitant {
        stream,
        ready: true,
    };
    let mut waits = 0;
    let mut step = client.connect_blocking(HOST, stream);
    loop {
        match step {
            Ok(stream) => return Ok((stream, waits)),
            Err(Unfinished::Failed(error)) => return Err(error),
            Err(Unfinished::Waiting(handshake)) => {
                waits += 1;
                step = handshake.go_on();
            }
        }
    }
}

fn until_ready<T>(mut step: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    loop {
        match step() {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            done => return done,
        }
    }
}

#[tokio::test]
async fn a_stream_that_is_not_ready_is_taken_up_again() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let other = Certificate::self_signed(Wanted::authority("Other Root"))?;
    let certificate = root.sign(Wanted::default())?;
    for (speaks, cipher) in Speaks::SITES {
        let server = serving(speaks, &certificate).await?;
        let address = server.address;
        let options = Options {
            alpn: vec![b"h2".to_vec()],
            ..Options::default()
        };
        let good = client(&root, options)?;
        let (answer, waits) = tokio::task::spawn_blocking(move || {
            let (mut stream, waits) = connect(&good, address)?;
            assert_eq!(stream.session().cipher(), Some(cipher));
            assert_eq!(stream.session().alpn(), Some(&b"h2"[..]));
            until_ready(|| stream.write_all(b"?"))?;
            let mut answer = [0; 2];
            until_ready(|| stream.read_exact(&mut answer))?;
            assert_eq!(until_ready(|| stream.read(&mut [0; 8]))?, 0, "the end");
            until_ready(|| stream.shutdown())?;
            Ok::<_, io::Error>((answer, waits))
        })
        .await??;
        assert_eq!(&answer, b"ok");
        assert!(waits > 0);

        let strict = trusting(&other)?;
        let refused = tokio::task::spawn_blocking(move || connect(&strict, address)).await?;
        let refused = refused.err().ok_or("it was taken")?;
        assert!(
            told(&refused).starts_with("UNABLE_TO_VERIFY_LEAF_SIGNATURE"),
            "{refused}"
        );
    }
    Ok(())
}
