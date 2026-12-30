//! The workers of a Node.js release of OneUptime that still run beside this server, as during a
//! rolling update: the scheduled jobs are left to them until they have stopped (#17073).

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use fred::interfaces::{ClientLike, KeysInterface};
use fred::types::{ClusterHash, CustomCommand};
use ou_cache::ValkeyCacheBackend;
use std::collections::BTreeSet;
use std::time::Duration;
use tokio::time::Instant;
use tracing::{debug, info, warn};

/// Node's queues with scheduled jobs.
pub(super) const NODE_SCHEDULE_QUEUES: [&str; 4] = [
    "Worker",
    "WorkerCritical",
    "WorkerNotifications",
    "Workflow",
];

/// What a Node worker sets at each of its checks for stalled jobs, for as long as until the next.
const NODE_WORKER_CHECK_KEY: &str = "bull:Worker:stalled-check";

/// What the queue of Node's scheduled workflows leaves in Valkey.
const NODE_WORKFLOW_QUEUE_KEY: &str = "bull:Workflow:meta";

/// Under these, by its release, a Node server notes for an hour that the workflows' schedules in
/// Valkey are those of the database.
const NODE_SCHEDULES_READ_KEYS: &str = "queue:schedules-reconciled:*";

/// How often to look whether Node's workers have stopped.
const LOOK_FOR_NODE_EVERY: Duration = Duration::from_secs(5);

/// How long scheduled jobs are left to Node's workers at most: longer than Kubernetes gives a
/// rollout by default (ten minutes), and no longer, as workers that hang run none.
const LEFT_TO_NODE_AT_MOST: Duration = Duration::from_secs(15 * 60);

/// The workers of a Node release that run this installation's scheduled jobs, while a server of
/// this release starts beside them (#17073).
#[derive(Debug, Clone)]
pub struct NodeWorkers {
    valkey: ValkeyCacheBackend,
    look_every: Duration,
    at_most: Duration,
}

impl NodeWorkers {
    /// Those connected to `valkey`.
    pub fn on(valkey: ValkeyCacheBackend) -> Self {
        Self {
            valkey,
            look_every: LOOK_FOR_NODE_EVERY,
            at_most: LEFT_TO_NODE_AT_MOST,
        }
    }

    /// Looks `every` so often, and waits `at_most` so long.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn waited_for(mut self, every: Duration, at_most: Duration) -> Self {
        self.look_every = every;
        self.at_most = at_most;
        self
    }

    /// Waits while any runs, but not for ever. Answers whether it waited for some that have
    /// stopped since.
    pub async fn stopped(&self) -> bool {
        let Some(releases) = self.running().await else {
            return false;
        };
        let named = match releases.len() {
            0 => "a Node.js release".to_owned(),
            _ => Vec::from_iter(releases).join(", "),
        };
        let minutes = self.at_most.as_secs() / 60;
        warn!("Servers of OneUptime {named} still run the scheduled jobs of this installation. This server leaves them to those until they have stopped, for {minutes} minutes at most.");
        let start = Instant::now();
        while start.elapsed() < self.at_most {
            tokio::time::sleep(self.look_every).await;
            if self.running().await.is_none() {
                info!("The servers of OneUptime {named} have stopped. This server runs the scheduled jobs now.");
                return true;
            }
        }
        warn!("Servers of OneUptime {named} still run after {minutes} minutes. This server runs the scheduled jobs beside them now, so each workflow on a schedule runs twice. Stop those servers.");
        false
    }

    /// Waits for as long as any runs. Answers whether one did.
    pub async fn gone(&self) -> bool {
        let mut one_ran = false;
        while self.running().await.is_some() {
            one_ran = true;
            tokio::time::sleep(self.look_every).await;
        }
        one_ran
    }

    /// Has a Node release that comes back read the workflows' schedules from the database as it
    /// starts. Within an hour of its last look there it would go by what it left in Valkey, and
    /// run no workflow made on this server, and the others when they were due before (#17074).
    pub async fn forget_schedules(&self) {
        if let Err(err) = self.try_forget_schedules().await {
            debug!(error = %err, "The mark on Node's workflow schedules stays in Valkey");
        }
    }

    pub(super) async fn try_forget_schedules(&self) -> Result<(), fred::error::Error> {
        let client = self.valkey.client();
        let left: i64 = client.exists(NODE_WORKFLOW_QUEUE_KEY).await?;
        if left == 0 {
            return Ok(());
        }
        let mut cursor = "0".to_owned();
        loop {
            let scan = CustomCommand::new_static("SCAN", ClusterHash::Random, false);
            let page = ["MATCH", NODE_SCHEDULES_READ_KEYS, "COUNT", "1000"].map(str::to_owned);
            let arguments = std::iter::once(cursor).chain(page).collect::<Vec<_>>();
            let (next, keys): (String, Vec<String>) = client.custom(scan, arguments).await?;
            if !keys.is_empty() {
                let _: i64 = client.del(keys).await?;
            }
            if next == "0" {
                return Ok(());
            }
            cursor = next;
        }
    }

    /// The releases of those that run now, as far as they name one, or `None` where none runs.
    /// A Valkey that does not list its connections, as some managed ones, tells by the key a
    /// worker keeps there; one that does not answer tells of none.
    pub async fn running(&self) -> Option<BTreeSet<String>> {
        self.try_running().await.unwrap_or_default()
    }

    /// [`Self::running`], or why Valkey does not answer.
    pub(super) async fn try_running(&self) -> Result<Option<BTreeSet<String>>, fred::error::Error> {
        match self.connections().await {
            Ok(connections) => Ok(node_releases(&connections, self.database())),
            Err(err) => {
                debug!(error = %err, "Valkey does not list its connections");
                Ok(self.keeps_a_check().await?.then(BTreeSet::new))
            }
        }
    }

    /// Whether any server of such a release is connected now that works on a queue, whichever one:
    /// BullMQ names its connection after that.
    ///
    /// # Errors
    ///
    /// When Valkey does not answer.
    pub async fn any_server_runs(&self) -> Result<bool, fred::error::Error> {
        match self.connections().await {
            Ok(connections) => {
                Ok(names_of(&connections, self.database()).any(|name| name.starts_with("bull:")))
            }
            Err(err) => {
                debug!(error = %err, "Valkey does not list its connections");
                self.keeps_a_check().await
            }
        }
    }

    fn database(&self) -> u8 {
        let config = self.valkey.client().client_config();
        config.database.unwrap_or(0)
    }

    async fn connections(&self) -> Result<String, fred::error::Error> {
        let list = CustomCommand::new_static("CLIENT", ClusterHash::Random, false);
        self.valkey.client().custom(list, vec!["LIST"]).await
    }

    /// Whether a worker checked for stalled jobs in the last half a minute.
    async fn keeps_a_check(&self) -> Result<bool, fred::error::Error> {
        let is_there: i64 = self.valkey.client().exists(NODE_WORKER_CHECK_KEY).await?;
        Ok(is_there > 0)
    }
}

/// The names of `connections` (`CLIENT LIST`'s answer) to `database` that have one. Another
/// database is another installation's.
fn names_of(connections: &str, database: u8) -> impl Iterator<Item = &str> {
    connections.lines().filter_map(move |connection| {
        let field = |name: &str| {
            connection
                .split_whitespace()
                .find_map(|field| field.strip_prefix(name)?.strip_prefix('='))
        };
        let is_here = field("db").is_none_or(|db| db.parse() == Ok(database));
        field("name").filter(|_| is_here)
    })
}

/// The releases of the workers of Node's scheduled jobs among `connections` to `database`, or
/// `None` where there is no such worker. BullMQ names a worker's connection after its queue,
/// `bull:` and the name in base64, and `:w:` with the worker's own name, which is its release.
fn node_releases(connections: &str, database: u8) -> Option<BTreeSet<String>> {
    let workers = NODE_SCHEDULE_QUEUES.map(|queue| format!("bull:{}", BASE64.encode(queue)));
    let mut releases = None;
    for name in names_of(connections, database) {
        let (worker, release) = name
            .split_once(":w:")
            .map_or((name, None), |(worker, release)| (worker, Some(release)));
        if workers.iter().any(|named| named == worker) {
            releases
                .get_or_insert_with(BTreeSet::new)
                .extend(release.map(str::to_owned));
        }
    }
    releases
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A connection's line as Valkey writes it.
    fn connection(name: &str, database: u8) -> String {
        format!("id=7 addr=10.0.0.7:51234 laddr=10.0.0.1:6379 fd=9 name={name} age=61 idle=1 flags=b db={database} sub=0 cmd=bzpopmin user=default")
    }

    #[test]
    fn a_node_worker_is_known_by_the_name_of_its_connection() {
        let releases = |lines: &[String]| node_releases(&lines.join("\n"), 0).map(Vec::from_iter);
        assert_eq!(releases(&[connection("", 0), connection("app", 0)]), None);
        // A queue without scheduled jobs, and another installation's workers.
        assert_eq!(
            releases(&[connection("bull:VGVsZW1ldHJ5:w:18.7.6", 0)]),
            None
        );
        assert_eq!(releases(&[connection("bull:V29ya2Vy:w:18.7.6", 3)]), None);
        assert_eq!(
            releases(&[
                connection("bull:V29ya2Vy:w:18.7.6", 0),
                connection("bull:V29ya2Zsb3c=:w:18.7.6", 0),
                connection("bull:V29ya2Zsb3c=:w:18.5.0", 0),
            ]),
            Some(vec!["18.5.0".to_owned(), "18.7.6".to_owned()])
        );
        // Older releases gave their workers no name.
        assert_eq!(releases(&[connection("bull:V29ya2Vy", 0)]), Some(vec![]));
    }

    #[test]
    fn the_connections_to_this_installations_database_are_told_from_the_others() {
        let connections = [
            connection("bull:VGVsZW1ldHJ5:w:18.7.6", 0),
            connection("", 0),
            connection("bull:V29ya2Vy", 3),
            "id=9 name=app db=0".to_owned(),
        ]
        .join("\n");
        let names = Vec::from_iter(names_of(&connections, 0));
        assert_eq!(names, ["bull:VGVsZW1ldHJ5:w:18.7.6", "", "app"]);
    }
}
