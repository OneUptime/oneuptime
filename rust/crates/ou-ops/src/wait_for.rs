//! `oneuptime wait-for`: the Helm chart's migrate Job waits, before it
//! migrates, until PostgreSQL and ClickHouse take TCP connections, as its
//! `wait-for-postgres` and `wait-for-clickhouse` init containers' bash loop
//! does (HelmChart/Public/oneuptime/templates/migrate-job.yaml):
//!
//! ```text
//! until (exec 3<>/dev/tcp/"$PGHOST"/"$PGPORT") 2>/dev/null; do
//!   echo "waiting for postgres at $PGHOST:$PGPORT ..."
//!   sleep 3
//! done
//! echo "postgres reachable at $PGHOST:$PGPORT"
//! ```
//!
//! A connection is opened and closed again; until one opens it says so and
//! tries again three seconds later, for as long as it takes: the Job's own
//! deadline (migrate.activeDeadlineSeconds) is what gives up. It exits 0.
//!
//! A try that gets no answer is given up after 15 seconds. While a database
//! restarts, in the same upgrade, no pod stands behind its address, and the
//! system would wait two minutes for an answer to that one try.

use std::io::Write;
use std::time::Duration;

use clap::Args;
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};

/// How many pauses a try may last: 15 seconds, in which a system has asked the
/// second DNS server too for the address of the name.
const PAUSES_PER_TRY: u32 = 5;

/// How long it waits between two tries, as the loop's `sleep 3`.
pub const PAUSE: Duration = Duration::from_secs(3);

/// `oneuptime wait-for`'s options.
#[derive(Debug, Clone, Args)]
pub struct WaitForArgs {
    /// What it waits for, as its lines name it: postgres, clickhouse.
    pub name: String,
    /// The host name or address it connects to.
    #[arg(long)]
    pub host: String,
    /// The TCP port it connects to.
    #[arg(long)]
    pub port: u16,
}

/// Waits until `args.host` takes a connection on `args.port`, trying again
/// `pause` after each try that failed or got no answer, and says so on `out`:
/// its exit code.
pub async fn wait_for(args: &WaitForArgs, pause: Duration, out: &mut dyn Write) -> i32 {
    let (name, host, port) = (&args.name, &args.host, args.port);
    let limit = pause * PAUSES_PER_TRY;
    while !matches!(
        timeout(limit, TcpStream::connect((host.as_str(), port))).await,
        Ok(Ok(_))
    ) {
        let _ = writeln!(out, "waiting for {name} at {host}:{port} ...");
        sleep(pause).await;
    }
    let _ = writeln!(out, "{name} reachable at {host}:{port}");
    0
}

/// `oneuptime wait-for` on this process's standard output.
pub async fn main(args: &WaitForArgs) -> i32 {
    wait_for(args, PAUSE, &mut std::io::stdout()).await
}
