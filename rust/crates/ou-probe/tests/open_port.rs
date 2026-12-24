//! The program that opens ports below 1024 for the probe, run as the probe runs it.
#![cfg(target_os = "linux")]

use ou_probe::receivers::open_port::handover::open_through;
use ou_probe::receivers::open_port::Transport;
use std::error::Error;
use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};

const PROGRAM: &str = env!("CARGO_BIN_EXE_oneuptime-open-port");

#[tokio::test]
async fn the_program_hands_over_open_ports() -> Result<(), Box<dyn Error>> {
    let program = Path::new(PROGRAM);
    let any = "127.0.0.1:0".parse()?;
    let opened = open_through(program, Transport::Udp, any, false).await;
    let udp = UdpSocket::from_std(opened.ok_or("no answer")??.into())?;
    let sender = UdpSocket::bind(any).await?;
    sender.send_to(b"a trap", udp.local_addr()?).await?;
    let mut heard = [0; 16];
    let heard_in_time = tokio::time::timeout(Duration::from_secs(10), udp.recv(&mut heard));
    let len = heard_in_time.await??;
    assert_eq!(&heard[..len], b"a trap");

    let opened = open_through(program, Transport::Tcp, any, false).await;
    let tcp = TcpListener::from_std(opened.ok_or("no answer")??.into())?;
    let mut sender = TcpStream::connect(tcp.local_addr()?).await?;
    sender.write_all(b"a message").await?;
    sender.shutdown().await?;
    let mut heard = Vec::new();
    tcp.accept().await?.0.read_to_end(&mut heard).await?;
    assert_eq!(heard, b"a message");

    // A port that is taken: the system's own reason.
    let taken = open_through(program, Transport::Udp, udp.local_addr()?, false).await;
    let refused = taken.ok_or("no answer")?.err().map(|error| error.kind());
    assert_eq!(refused, Some(ErrorKind::AddrInUse));

    // A probe without the program, such as one built from the sources.
    let missing = open_through(Path::new("/no/such/program"), Transport::Udp, any, false).await;
    assert!(missing.is_none());
    Ok(())
}
