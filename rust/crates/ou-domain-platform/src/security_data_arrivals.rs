//! Which projects the pipelines of the security product look at (Node's `SecurityDataArrivals`).
//!
//! The log scan, the telemetry scan, the forwarding to SIEMs and the threat intel matching read
//! what arrived for a project since its last turn, and a turn asks PostgreSQL and ClickHouse the
//! same whether or not something did. Most projects send nothing most of the time. So the
//! projects whose rows ClickHouse has just stored are noted in Valkey ([`SecurityDataArrivals`]),
//! and a project has its turn when something arrived after what its turns have read
//! ([`Pipeline`]), or when its last turn is five minutes old.
//!
//! A note that is lost costs its project those five minutes and never an event: a turn reads on
//! from the project's own place, however late it comes. While Valkey is away, and on a server
//! without one, nobody knows what arrived, and every project has its turn every minute.

use crate::security_project_turns::{give_turns, Turn};
use chrono::{DateTime, TimeDelta, Utc};
use ou_cache::ValkeyCacheBackend;
use ou_db_pg::milestones::normalized_clickhouse_table;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde::Deserialize;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::runtime::Handle;
use tokio::time::Instant;
use uuid::Uuid;

pub(crate) const LOGS: &str = "LogItemV3";
pub(crate) const SPANS: &str = "SpanItemV3";
pub(crate) const NETWORK_FLOWS: &str = "NetworkFlowV1";
pub(crate) const AUDIT_LOG: &str = "AuditLogV2";
pub(crate) const RUM_SESSIONS: &str = "RumSessionV1";
pub(crate) const SECURITY_EVENTS: &str = "SecurityEventItemV1";
/// The tables the pipelines read.
const TABLES: [&str; 6] = [
    LOGS,
    SPANS,
    NETWORK_FLOWS,
    AUDIT_LOG,
    RUM_SESSIONS,
    SECURITY_EVENTS,
];

/// How many projects a pipeline works for at once.
const PROJECTS_AT_ONCE: usize = 8;
/// How old the last turn of a project gets for which nothing arrives.
const IDLE_TURN_EVERY: TimeDelta = TimeDelta::minutes(5);
/// What arrived this long before the moment a project has read up to counts as unread: notes
/// are written a second late, and the clocks of two servers differ a little.
const MARGIN: TimeDelta = TimeDelta::seconds(60);
/// How long a server gathers projects before it writes them.
const GATHERED_FOR: Duration = Duration::from_secs(1);
/// How long a table's notes are kept after the last.
const KEPT_FOR: Duration = Duration::from_secs(2 * 24 * 60 * 60);

/// Where the latest arrival of each project in `table` is kept.
fn key_of(table: &str) -> String {
    format!("security-data-arrivals:{table}")
}

/// Notes the projects whose rows this server stored, for the pipelines that read them.
#[derive(Debug, Clone)]
pub struct SecurityDataArrivals {
    valkey: Arc<ValkeyCacheBackend>,
    /// The projects noted since the last write, by table.
    gathered: Arc<Mutex<BTreeMap<&'static str, HashSet<Uuid>>>>,
}

impl SecurityDataArrivals {
    /// Notes them in `valkey`.
    pub fn new(valkey: Arc<ValkeyCacheBackend>) -> Self {
        Self {
            valkey,
            gathered: Arc::default(),
        }
    }

    /// Notes the projects of `rows`, lines of JSON ClickHouse has just stored in `table`. They
    /// are written a second later, with those of other rows.
    pub fn note(&self, table: &str, rows: &[u8]) {
        let table = normalized_clickhouse_table(table);
        let Some(table) = TABLES.into_iter().find(|name| *name == table) else {
            return;
        };
        let projects = projects_of(rows);
        if projects.is_empty() {
            return;
        }
        let is_first = {
            let mut gathered = self.gathered.lock();
            let is_first = gathered.is_empty();
            gathered.entry(table).or_default().extend(projects);
            is_first
        };
        let Ok(runtime) = Handle::try_current() else {
            return;
        };
        if is_first {
            let arrivals = self.clone();
            runtime.spawn(async move {
                tokio::time::sleep(GATHERED_FOR).await;
                arrivals.write().await;
            });
        }
    }

    /// Writes what was noted and not written yet.
    pub async fn write(&self) {
        let gathered = std::mem::take(&mut *self.gathered.lock());
        let now = Utc::now().timestamp_millis();
        for (table, projects) in gathered {
            let projects: Vec<String> = projects.iter().map(Uuid::to_string).collect();
            let key = key_of(table);
            match self
                .valkey
                .note_latest(&key, &projects, now, KEPT_FOR)
                .await
            {
                Ok(()) => {}
                Err(error) if error.is_away() => {}
                Err(error) => {
                    tracing::warn!(table, projects = projects.len(), %error, "SecurityDataArrivals: could not note for which projects data arrived. They wait up to five minutes for their next turn")
                }
            }
        }
    }
}

/// The projects of `rows`, lines of JSON.
fn projects_of(rows: &[u8]) -> HashSet<Uuid> {
    #[derive(Deserialize)]
    struct Row<'a> {
        #[serde(borrow, rename = "projectId")]
        project_id: Cow<'a, str>,
    }
    let mut projects = HashSet::new();
    // The rows of one insert are mostly one project's.
    let mut last = Cow::Borrowed("");
    for line in rows.split(|byte| *byte == b'\n') {
        let Ok(row) = serde_json::from_slice::<Row<'_>>(line) else {
            continue;
        };
        if row.project_id != last {
            projects.extend(Uuid::parse_str(&row.project_id));
            last = row.project_id;
        }
    }
    projects
}

/// A pipeline that reads what arrived for each project since its last turn.
pub(crate) struct Pipeline {
    /// Its name in the server's log.
    pub(crate) name: &'static str,
    /// Reads what the projects turned on: the project, the kind of data it reads, up to when it
    /// has read what arrived, as the pipeline writes it, and when it last had a turn. The one
    /// that has waited longest comes first.
    pub(crate) turned_on: &'static str,
    /// The table data of a kind arrives in; none for a kind the pipeline does not read.
    pub(crate) table_of: fn(kind: &str) -> Option<&'static str>,
}

/// Something a project turned on.
struct TurnedOn {
    project_id: Uuid,
    table: &'static str,
    read_up_to: Option<DateTime<Utc>>,
    last_turn_at: Option<DateTime<Utc>>,
}

impl TurnedOn {
    /// Whether it has something to read at `now`, or nobody can tell; `latest` is when its
    /// project's data last arrived.
    fn is_due(&self, latest: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
        let (Some(latest), Some(read_up_to), Some(last_turn_at)) =
            (latest, self.read_up_to, self.last_turn_at)
        else {
            return true;
        };
        latest > read_up_to - MARGIN || now - last_turn_at >= IDLE_TURN_EVERY
    }
}

impl Pipeline {
    /// One round, which begins no work once `budget` is over: a turn for each project that has
    /// something to read, as [`give_turns`] gives them. Returns what each turn did.
    ///
    /// # Errors
    ///
    /// When the projects cannot be read.
    pub(crate) async fn run_round<Done, Working>(
        &self,
        deps: &ExecutorDeps,
        budget: Duration,
        turn: impl Fn(Uuid, Instant) -> Working,
    ) -> Result<Vec<Done>, String>
    where
        Working: Future<Output = Turn<Done>>,
    {
        let deadline = Instant::now() + budget;
        let waiting = || self.projects_due(deps, Utc::now());
        give_turns(self.name, PROJECTS_AT_ONCE, deadline, waiting, turn).await
    }

    /// The projects whose turn it is at `now`, the one that has waited longest first.
    async fn projects_due(
        &self,
        deps: &ExecutorDeps,
        now: DateTime<Utc>,
    ) -> Result<Vec<Uuid>, String> {
        type Row = (Uuid, String, Option<String>, Option<DateTime<Utc>>);
        let rows: Vec<Row> = sqlx::query_as(self.turned_on)
            .fetch_all(&deps.pool)
            .await
            .map_err(|error| format!("{}: the projects could not be read: {error}", self.name))?;
        let turned_on: Vec<TurnedOn> = rows
            .into_iter()
            .filter_map(|(project_id, kind, read_up_to, last_turn_at)| {
                let read_up_to = read_up_to.and_then(|at| at.parse::<DateTime<Utc>>().ok());
                Some(TurnedOn {
                    project_id,
                    table: (self.table_of)(&kind)?,
                    read_up_to,
                    last_turn_at,
                })
            })
            .collect();
        let latest = latest_arrivals(deps.valkey.as_deref(), &turned_on, now).await;
        let mut in_line = HashSet::new();
        Ok(turned_on
            .iter()
            .filter(|on| on.is_due(latest.get(&(on.table, on.project_id)).copied(), now))
            .map(|on| on.project_id)
            .filter(|project_id| in_line.insert(*project_id))
            .collect())
    }
}

/// When the data that `turned_on` reads last arrived, by table and project: nothing where nobody
/// can tell.
async fn latest_arrivals(
    valkey: Option<&ValkeyCacheBackend>,
    turned_on: &[TurnedOn],
    now: DateTime<Utc>,
) -> HashMap<(&'static str, Uuid), DateTime<Utc>> {
    let mut latest = HashMap::new();
    let Some(valkey) = valkey else {
        return latest;
    };
    for table in TABLES {
        let readers = turned_on.iter().filter(|on| on.table == table);
        let projects: Vec<Uuid> = readers.map(|on| on.project_id).collect();
        let members: Vec<String> = projects.iter().map(Uuid::to_string).collect();
        let key = key_of(table);
        let read = valkey.latest_of(&key, &members, now.timestamp_millis(), KEPT_FOR);
        match read.await {
            Ok(moments) => latest.extend(projects.into_iter().zip(moments).filter_map(
                |(project_id, at)| {
                    Some(((table, project_id), DateTime::from_timestamp_millis(at)?))
                },
            )),
            Err(error) if error.is_away() => {}
            Err(error) => {
                tracing::warn!(table, %error, "SecurityDataArrivals: could not read for which projects data arrived. Every project has its turn")
            }
        }
    }
    latest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_projects_of_stored_rows_are_found_and_nothing_a_row_says_passes_for_one() {
        let [a, b, c] = [1, 2, 3].map(Uuid::from_u128);
        let rows = format!(
            concat!(
                r#"{{"_id":"1","projectId":"{a}","body":"in"}}"#,
                "\n",
                r#"{{"projectId":"{a}","body":"\"projectId\":\"{c}\""}}"#,
                "\n",
                r#"{{"attributes":{{"projectId":"{c}"}},"projectId":"{b}"}}"#,
                "\n\n",
                r#"{{"attributes":{{"projectId":"{c}"}}}}"#,
                "\n",
                r#"{{"projectId":"none"}}"#,
                "\n",
                r#"{{"projectId":"{a}"}}"#,
                "\n",
                r#"{{"projectId":"{c}""#,
            ),
            a = a,
            b = b,
            c = c
        );
        assert_eq!(projects_of(rows.as_bytes()), HashSet::from([a, b]));
        assert_eq!(projects_of(b""), HashSet::new());
    }

    #[test]
    fn a_project_has_its_turn_when_something_arrived_or_nobody_can_tell() {
        let now = DateTime::<Utc>::UNIX_EPOCH + TimeDelta::days(20_000);
        let ago = |seconds| now - TimeDelta::seconds(seconds);
        // The last turn, a minute ago, read what had arrived a quarter of a minute before it.
        let on = |read_up_to, last_turn_at| TurnedOn {
            project_id: Uuid::nil(),
            table: LOGS,
            read_up_to,
            last_turn_at,
        };
        let idle = on(Some(ago(75)), Some(ago(60)));
        assert!(!idle.is_due(Some(ago(3600)), now));
        assert!(!idle.is_due(Some(ago(75 + 60)), now));
        // Within the margin, while the turn ran, and since.
        for arrived in [75 + 59, 75, 62, 1] {
            assert!(idle.is_due(Some(ago(arrived)), now), "{arrived}");
        }
        assert!(idle.is_due(None, now));
        assert!(on(None, Some(ago(60))).is_due(Some(ago(3600)), now));
        assert!(on(Some(ago(75)), None).is_due(Some(ago(3600)), now));
        assert!(!on(Some(ago(314)), Some(ago(299))).is_due(Some(ago(3600)), now));
        assert!(on(Some(ago(315)), Some(ago(300))).is_due(Some(ago(3600)), now));
    }
}
