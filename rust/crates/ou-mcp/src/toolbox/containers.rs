//! The containers of one Docker or Podman host: the ones that stopped reporting, then the busiest
//! (`Common/Server/Utils/AI/Toolbox/{ContainerTools,ContainerActivity}.ts`).
//!
//! A host's metrics read as the host's are an average or a peak over every container. That hides
//! what someone on call looks for first: the one container that eats the CPU, and the one that
//! does not run any more, which sends nothing rather than a zero.

use std::cmp::Ordering;
use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use ou_ai::read_widgets::{Column, ReadWidget, Shown};
use ou_ai::setup_actions::words::{term, text as said, Sentence};
use serde_json::{json, Map, Value};

use super::args::{iso, Args, TimeRange};
use super::attributes::Interval;
use super::citation::window_words;
use super::error::ToolError;
use super::metrics::aggregate;
use super::read::{moment, number, rows_of, text, Reader};
use super::resources::{read_scoped, Kind, Scoped, Signal};
use super::serialize::{serialize_rows, Row, HIDE_ALL};
use super::shown::{window as window_of, window_line};
use super::{Gate, ToolOutput};
use crate::caller::parse_node_uuid;

/// How long before the window a container counts as one seen before it.
const LOOKBACK_MINUTES: i64 = 15;
/// The most containers one call reads, the highest CPU peak first.
const MAX_CONTAINERS: i64 = 100;
/// The most buckets of CPU one call reads of each.
const MAX_BUCKETS: i64 = 90;
/// The most rows one read of the telemetry answers (`LIMIT_PER_PROJECT`).
const MAX_ROWS: i64 = 10_000;
/// The most containers listed.
const MAX_LISTED: i64 = 25;
/// How long a container says nothing, while others of its host do, before it has stopped.
const STALE_AFTER_MINUTES: i64 = 2;

const NAME: &str = "resource.container.name";
const IMAGE: &str = "resource.container.image.name";

const CPU: &str = "container.cpu.utilization";
const MEMORY: &str = "container.memory.percent";
const RESTARTS: &str = "container.restarts";

/// The kind of host `resourceType` names: only these report their containers.
fn host_kind(args: &Args<'_>) -> Result<&'static Kind, ToolError> {
    Kind::asked(args)
        .ok()
        .filter(|kind| ["DockerHost", "PodmanHost"].contains(&kind.table))
        .ok_or_else(|| {
            ToolError::bad_data("resourceType must be DockerHost or PodmanHost: only a Docker or Podman host reports its containers.")
        })
}

/// Who may list a host's containers: whoever may read the host, and its metrics.
pub(super) fn gates(args: &Args<'_>) -> Result<Vec<Gate>, ToolError> {
    Ok(vec![
        Gate::ReadsTable(host_kind(args)?.table),
        Signal::Metrics.gate(),
    ])
}

/// What makes a container the busiest (`ContainerSortBy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortBy {
    Cpu,
    Memory,
    Restarts,
}

impl SortBy {
    fn asked(args: &Args<'_>) -> Result<Self, ToolError> {
        match args.string("sortBy") {
            None | Some("cpu") => Ok(Self::Cpu),
            Some("memory") => Ok(Self::Memory),
            Some("restarts") => Ok(Self::Restarts),
            Some(_) => Err(ToolError::bad_data(
                "sortBy must be cpu, memory or restarts.",
            )),
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Memory => "memory",
            Self::Restarts => "restarts",
        }
    }
}

/// `query_containers`: the containers of a host over a window, those that stopped first.
pub(super) async fn query_containers(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let kind = host_kind(&args)?;
    let id = args
        .string("resourceId")
        .filter(|id| parse_node_uuid(id).is_some())
        .ok_or_else(|| {
            ToolError::bad_data("resourceId must be the host's OneUptime UUID. Find it in the starting context or with query_telemetry_resources.")
        })?;
    let window = args.time_range(1, 7)?;
    let sort_by = SortBy::asked(&args)?;
    let limit = args.number("limit", 10, 1, MAX_LISTED) as usize;

    // The host as its reader reads it: one that is not found has no metrics read.
    let host = read_scoped(read, kind, id, Signal::Metrics).await?;
    let host_name = text(&host.record, "name")
        .or_else(|| text(&host.record, "hostIdentifier"))
        .unwrap_or_else(|| id.to_owned());
    let host_label = match kind.table {
        "DockerHost" => format!("Docker host {host_name}"),
        _ => format!("Podman host {host_name}"),
    };

    let with_lookback = TimeRange {
        start: window.start - Duration::minutes(LOOKBACK_MINUTES),
        end: window.end,
    };
    let interval = activity_interval(with_lookback);
    let of = |metric, aggregation, window, interval| Read {
        metric,
        aggregation,
        window,
        interval,
    };
    let (cpu, memory, most_restarts, fewest_restarts) = futures::join!(
        per_container(read, &host, of(CPU, "Avg", with_lookback, interval)),
        per_container(read, &host, of(MEMORY, "Max", window, Interval::Total)),
        per_container(read, &host, of(RESTARTS, "Max", window, Interval::Total)),
        per_container(read, &host, of(RESTARTS, "Min", window, Interval::Total)),
    );
    let cpu = cpu?;
    let is_cut = cpu.get("truncated").and_then(Value::as_bool) == Some(true);
    let fewest = by_container(&fewest_restarts?);
    let restarts: HashMap<String, f64> = by_container(&most_restarts?)
        .into_iter()
        .filter_map(|(name, most)| {
            let restarts = (most - fewest.get(&name)?).round().max(0.0);
            Some((name, restarts))
        })
        .collect();

    let buckets: Vec<Bucket> = rows_of(&cpu, "data").iter().filter_map(bucket).collect();
    let mut activity = summarize(
        &buckets,
        window,
        interval.length(),
        &by_container(&memory?),
        &restarts,
    );
    activity.sort(sort_by);

    let listed = &activity.containers[..limit.min(activity.containers.len())];
    let rows: Vec<Row> = listed.iter().map(Container::row).collect();
    let mut result = serialize_rows(&rows, HIDE_ALL);
    result.is_truncated |= is_cut || listed.len() < activity.containers.len();
    let notes = activity.notes(&host_label, window, sort_by, listed.len(), is_cut);
    result.text = format!("{}\n{}", result.text, notes.join(" "));
    let host = ("host", said(&host_label));
    let mut values = window_of(window.start, window.end);
    values.push(host.clone());
    // What a responder reads first comes first; the image, often the longest value, comes last.
    let columns = [
        Column::text("container", "Container"),
        Column::text("status", "Status"),
        Column::number("cpuAvg", "CPU avg %"),
        Column::number("cpuPeak", "CPU peak %"),
        Column::number("memoryPeak", "Memory peak %"),
        Column::number("restarts", "Restarts"),
        Column::date("lastSeen", "Last seen"),
        Column::text("image", "Image"),
    ];
    let table = (!listed.is_empty()).then(|| {
        ReadWidget::table(
            &Sentence::of("Containers of {{host}}", vec![host]),
            &columns,
            listed.iter().map(Container::cells).collect(),
        )
        .saying(&window_line(window.start, window.end))
    });
    Ok(ToolOutput::of(
        result,
        Sentence::of("Containers of {{host}}, {{start}} – {{end}}", values),
        kind.page(Some(id)),
    )
    .showing(table))
}

/// The shortest buckets that keep the lookback and the window to [`MAX_BUCKETS`]
/// (`chooseActivityInterval`): a minute for a window of up to about an hour, which is what "it
/// stopped three minutes before the incident" needs.
fn activity_interval(window: TimeRange) -> Interval {
    [
        Interval::Minute,
        Interval::FiveMinutes,
        Interval::FifteenMinutes,
        Interval::ThirtyMinutes,
        Interval::Hour,
    ]
    .into_iter()
    .find(|interval| interval.buckets_in(window) <= MAX_BUCKETS)
    .unwrap_or(Interval::Day)
}

/// A read of one metric of every container of a host.
struct Read {
    metric: &'static str,
    aggregation: &'static str,
    window: TimeRange,
    interval: Interval,
}

/// One metric of each of a host's containers (`readContainerMetric`), by its name, and its CPU by
/// its image too.
async fn per_container(read: Reader<'_>, host: &Scoped, of: Read) -> Result<Value, ToolError> {
    let mut query = host.metrics_in(read, of.window, None).await?;
    query.insert("name".to_owned(), json!(of.metric));
    let group_by: &[&str] = match of.metric {
        CPU => &[NAME, IMAGE],
        _ => &[NAME],
    };
    let rows = MAX_CONTAINERS * (of.interval.buckets_in(of.window) + 1);
    aggregate(
        read,
        of.aggregation,
        &query,
        of.window,
        json!({
            "aggregationInterval": of.interval.name(),
            "groupByAttributeKeys": group_by,
            "topK": { "count": MAX_CONTAINERS, "rankBy": "max" },
            "sort": { "time": "ASC" },
            "limit": rows.min(MAX_ROWS),
        }),
    )
    .await
}

/// The attribute `key` of a grouped row; empty without one.
fn attribute<'a>(row: &'a Map<String, Value>, key: &str) -> &'a str {
    row.get("attributes")
        .and_then(|attributes| attributes.get(key))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
}

/// A read over the whole window, as each container's value (`readPerContainer`).
fn by_container(answer: &Value) -> HashMap<String, f64> {
    rows_of(answer, "data")
        .iter()
        .filter_map(|row| Some((attribute(row, NAME).to_owned(), number(row, "value")?)))
        .filter(|(name, _)| !name.is_empty())
        .collect()
}

/// A container's CPU in one bucket.
#[derive(Debug, Clone)]
struct Bucket {
    name: String,
    image: String,
    at: DateTime<Utc>,
    cpu: Option<f64>,
}

fn bucket(row: &Map<String, Value>) -> Option<Bucket> {
    Some(Bucket {
        name: Some(attribute(row, NAME).to_owned()).filter(|name| !name.is_empty())?,
        image: attribute(row, IMAGE).to_owned(),
        at: row.get("timestamp").and_then(moment)?,
        cpu: number(row, "value"),
    })
}

/// Whether a container still reports (`ContainerStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Stopped,
    Started,
    Reporting,
}

/// What one container did.
#[derive(Debug, Clone, PartialEq)]
struct Container {
    name: String,
    image: String,
    /// The images it ran before this one, the oldest first.
    images_before: Vec<String>,
    status: Status,
    first_seen: DateTime<Utc>,
    last_seen: DateTime<Utc>,
    cpu_average: Option<f64>,
    cpu_peak: Option<f64>,
    memory_peak: Option<f64>,
    restarts: Option<f64>,
}

impl Container {
    /// A line of the answer.
    fn row(&self) -> Row {
        let percent = |value: Option<f64>| match value {
            Some(value) => json!(round1(value)),
            None => json!("no data"),
        };
        let mut row: Row = vec![
            ("container", json!(self.name)),
            (
                "image",
                json!(match self.image.as_str() {
                    "" => "unknown",
                    image => image,
                }),
            ),
        ];
        if !self.images_before.is_empty() {
            row.push(("imageChangedFrom", json!(self.images_before.join(", "))));
        }
        row.push((
            "status",
            json!(match self.status {
                Status::Stopped => "stopped reporting",
                Status::Started => "started in the window",
                Status::Reporting => "reporting",
            }),
        ));
        row.push(("lastSeen", json!(iso(self.last_seen))));
        if self.status == Status::Started {
            row.push(("firstSeen", json!(iso(self.first_seen))));
        }
        row.extend([
            ("cpuAvgPercent", percent(self.cpu_average)),
            ("cpuPeakPercent", percent(self.cpu_peak)),
            ("memoryPeakPercent", percent(self.memory_peak)),
            (
                "restartsInWindow",
                match self.restarts {
                    Some(restarts) => json!(restarts),
                    None => json!("no data"),
                },
            ),
        ]);
        row
    }

    /// A line of the table under an answer.
    fn cells(&self) -> Vec<Shown> {
        let status = match self.status {
            Status::Stopped => "Stopped reporting",
            Status::Started => "Started in this window",
            Status::Reporting => "Reporting",
        };
        vec![
            json!(self.name).into(),
            term(status).into(),
            json!(self.cpu_average.map(round1)).into(),
            json!(self.cpu_peak.map(round1)).into(),
            json!(self.memory_peak.map(round1)).into(),
            json!(self.restarts).into(),
            json!(iso(self.last_seen)).into(),
            json!(self.image).into(),
        ]
    }
}

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

/// What a host's containers did (`ContainerActivitySummary`).
#[derive(Debug)]
struct Activity {
    containers: Vec<Container>,
    /// When any of them was last seen.
    host_last_seen: Option<DateTime<Utc>>,
}

/// What each container did, out of its buckets (`ContainerActivityUtil.summarize`). One that says
/// nothing for [`STALE_AFTER_MINUTES`], or two buckets, while others of the host go on, stopped.
fn summarize(
    buckets: &[Bucket],
    window: TimeRange,
    bucket_length: Duration,
    memory: &HashMap<String, f64>,
    restarts: &HashMap<String, f64>,
) -> Activity {
    let host_last_seen = buckets.iter().map(|bucket| bucket.at).max();
    let stale_after = Duration::minutes(STALE_AFTER_MINUTES).max(bucket_length * 2);

    let mut by_name: Vec<(&str, Vec<&Bucket>)> = Vec::new();
    for bucket in buckets {
        match by_name.iter_mut().find(|(name, _)| *name == bucket.name) {
            Some((_, of)) => of.push(bucket),
            None => by_name.push((&bucket.name, vec![bucket])),
        }
    }
    let containers = by_name
        .into_iter()
        .filter_map(|(name, of)| {
            let first_seen = of.iter().map(|bucket| bucket.at).min()?;
            let last_seen = of.iter().map(|bucket| bucket.at).max()?;

            // Each image, and when the container was first and last seen with it.
            let mut images: Vec<(&str, DateTime<Utc>, DateTime<Utc>)> = Vec::new();
            for bucket in &of {
                match images.iter_mut().find(|(image, ..)| *image == bucket.image) {
                    Some((_, first, last)) => {
                        *first = bucket.at.min(*first);
                        *last = bucket.at.max(*last);
                    }
                    None => images.push((&bucket.image, bucket.at, bucket.at)),
                }
            }
            images.sort_by_key(|(_, first, _)| *first);
            let image = images
                .iter()
                .max_by_key(|(_, _, last)| *last)
                .map_or("", |(image, ..)| *image);

            let cpu: Vec<f64> = of
                .iter()
                .filter(|bucket| bucket.at >= window.start && bucket.at <= window.end)
                .filter_map(|bucket| bucket.cpu)
                .collect();
            let has_stopped = host_last_seen.is_some_and(|host| host - last_seen >= stale_after);
            Some(Container {
                name: name.to_owned(),
                image: image.to_owned(),
                images_before: images
                    .iter()
                    .map(|(image, ..)| *image)
                    .filter(|before| !before.is_empty() && *before != image)
                    .map(str::to_owned)
                    .collect(),
                status: if has_stopped {
                    Status::Stopped
                } else if first_seen >= window.start {
                    Status::Started
                } else {
                    Status::Reporting
                },
                first_seen,
                last_seen,
                cpu_average: (!cpu.is_empty()).then(|| cpu.iter().sum::<f64>() / cpu.len() as f64),
                cpu_peak: cpu.iter().copied().reduce(f64::max),
                memory_peak: memory.get(name).copied(),
                restarts: restarts.get(name).copied(),
            })
        })
        .collect();
    Activity {
        containers,
        host_last_seen,
    }
}

impl Activity {
    /// The ones that stopped first, the latest of them first; then the busiest
    /// (`ContainerActivityUtil.sort`).
    fn sort(&mut self, by: SortBy) {
        let score = |container: &Container| {
            let of = |value: Option<f64>| value.unwrap_or(-1.0);
            let cpu = [of(container.cpu_average), of(container.cpu_peak)];
            match by {
                SortBy::Cpu => [cpu[0], cpu[1], of(container.memory_peak)],
                SortBy::Memory => [of(container.memory_peak), cpu[0], cpu[1]],
                SortBy::Restarts => [of(container.restarts), cpu[0], cpu[1]],
            }
        };
        self.containers.sort_by(|a, b| {
            let stopped = |container: &Container| container.status == Status::Stopped;
            stopped(b)
                .cmp(&stopped(a))
                .then_with(|| match stopped(a) && stopped(b) {
                    true => b.last_seen.cmp(&a.last_seen),
                    false => Ordering::Equal,
                })
                .then_with(|| score(b).partial_cmp(&score(a)).unwrap_or(Ordering::Equal))
                .then_with(|| a.name.cmp(&b.name))
        });
    }

    /// What an agent is told of them: how to read the list, and what is not in it.
    fn notes(
        &self,
        host: &str,
        window: TimeRange,
        sort_by: SortBy,
        listed: usize,
        is_cut: bool,
    ) -> Vec<String> {
        let mut notes = vec![format!(
            "Containers of {host}, window {} (containers seen in the {LOOKBACK_MINUTES} minutes before it count too).",
            window_words(window.start, window.end)
        )];
        let total = self.containers.len();
        let Some(host_last_seen) = self.host_last_seen.filter(|_| total > 0) else {
            notes.push(format!("No container reported {CPU} for this host in that time. The host's collector may not be running, or it runs no containers. Missing data is not evidence of health."));
            return notes;
        };
        let stopped = self
            .containers
            .iter()
            .filter(|container| container.status == Status::Stopped)
            .count();
        notes.push(format!(
            "{total} container(s) reported; {stopped} stopped reporting (silent for at least {STALE_AFTER_MINUTES} minutes while the host's other containers kept reporting, up to {}). A stopped or crashed container sends nothing rather than zero.",
            iso(host_last_seen)
        ));
        notes.push(format!("Stopped containers first, then the busiest by {}. CPU is in percent of one core (100 = one full core), averaged per bucket; memory is the peak percent of the container's limit or the host's memory.", sort_by.name()));
        if listed < total {
            notes.push(format!("Listing {listed} of {total}: raise limit (max {MAX_LISTED}) or sort differently to see others."));
        }
        if is_cut {
            notes.push(format!("More than {MAX_CONTAINERS} containers matched or the read reached its row limit: these are the ones with the highest CPU peak. Use a shorter window for the rest."));
        }
        if window.end - host_last_seen > Duration::minutes(10) {
            notes.push(format!("The host's containers last reported at {}, well before the window's end: the whole collector may have stopped.", iso(host_last_seen)));
        }
        notes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(minute: i64) -> DateTime<Utc> {
        DateTime::<Utc>::from_timestamp(1_767_225_600 + minute * 60, 0).unwrap_or_default()
    }

    fn window() -> TimeRange {
        TimeRange {
            start: at(0),
            end: at(60),
        }
    }

    /// A container's CPU once a minute, from one minute to another.
    fn seen(name: &str, image: &str, minutes: std::ops::Range<i64>, cpu: f64) -> Vec<Bucket> {
        minutes
            .map(|minute| Bucket {
                name: name.to_owned(),
                image: image.to_owned(),
                at: at(minute),
                cpu: Some(cpu),
            })
            .collect()
    }

    fn activity(buckets: &[Bucket], sort_by: SortBy) -> Activity {
        let memory = HashMap::from([("api".to_owned(), 20.0), ("db".to_owned(), 81.26)]);
        let restarts = HashMap::from([("api".to_owned(), 3.0)]);
        let mut activity = summarize(buckets, window(), Duration::minutes(1), &memory, &restarts);
        activity.sort(sort_by);
        activity
    }

    #[test]
    fn a_container_that_went_silent_is_first_then_the_busiest() {
        let buckets = [
            seen("api", "api:2", -15..60, 250.0),
            seen("db", "postgres:16", -15..60, 40.0),
            seen("worker", "worker:1", -15..30, 5.0),
            // It stopped before the window, and has no CPU in it.
            seen("cron", "cron:1", -15..-5, 1.0),
            seen("new", "new:1", 20..60, 1.0),
        ]
        .concat();
        let by_cpu = activity(&buckets, SortBy::Cpu);
        let told: Vec<(&str, Status)> = by_cpu
            .containers
            .iter()
            .map(|container| (container.name.as_str(), container.status))
            .collect();
        assert_eq!(
            told,
            [
                ("worker", Status::Stopped),
                ("cron", Status::Stopped),
                ("api", Status::Reporting),
                ("db", Status::Reporting),
                ("new", Status::Started),
            ]
        );
        assert_eq!(by_cpu.containers[1].cpu_average, None);
        let by_memory = activity(&buckets, SortBy::Memory);
        assert_eq!(by_memory.containers[2].name, "db");

        let rows: Vec<Row> = by_cpu.containers.iter().map(Container::row).collect();
        let written = serialize_rows(&rows, HIDE_ALL).text;
        assert!(written.contains("- container=cron | image=cron:1 | status=stopped reporting | lastSeen=2025-12-31T23:54:00.000Z | cpuAvgPercent=no data | cpuPeakPercent=no data | memoryPeakPercent=no data | restartsInWindow=no data"), "{written}");
        assert!(written.contains("- container=db | image=postgres:16 | status=reporting | lastSeen=2026-01-01T00:59:00.000Z | cpuAvgPercent=40 | cpuPeakPercent=40 | memoryPeakPercent=81.3 | restartsInWindow=no data"), "{written}");
        assert!(written.contains("- container=new | image=new:1 | status=started in the window | lastSeen=2026-01-01T00:59:00.000Z | firstSeen=2026-01-01T00:20:00.000Z"), "{written}");
        assert!(written.contains("restartsInWindow=3"), "{written}");

        let notes = by_cpu.notes("Docker host web-1", window(), SortBy::Cpu, 3, false);
        assert!(notes[1].starts_with("5 container(s) reported; 2 stopped reporting"));
        assert!(notes[3].starts_with("Listing 3 of 5:"));
        assert_eq!(notes.len(), 4);
    }

    #[test]
    fn a_container_that_changed_its_image_names_the_one_before() {
        let buckets = [
            seen("api", "api:1", -15..10, 10.0),
            seen("api", "api:2", 11..60, 20.0),
        ]
        .concat();
        let activity = activity(&buckets, SortBy::Cpu);
        assert_eq!(activity.containers.len(), 1);
        assert_eq!(activity.containers[0].image, "api:2");
        assert_eq!(activity.containers[0].images_before, ["api:1"]);
        assert_eq!(activity.containers[0].status, Status::Reporting);
    }

    #[test]
    fn a_host_that_says_nothing_is_not_said_to_be_well() {
        let silent = activity(&[], SortBy::Cpu);
        let notes = silent.notes("Podman host db-1", window(), SortBy::Cpu, 0, false);
        assert!(notes[1].contains("Missing data is not evidence of health."));
        let early = activity(&seen("api", "api:1", -15..10, 10.0), SortBy::Cpu);
        let notes = early.notes("Podman host db-1", window(), SortBy::Cpu, 1, true);
        assert!(notes
            .iter()
            .any(|note| note.contains("the whole collector may have stopped")));
        assert!(notes
            .iter()
            .any(|note| note.starts_with("More than 100 containers matched")));
    }

    #[test]
    fn a_long_window_is_read_in_longer_buckets() {
        for (minutes, wanted) in [
            (60, Interval::Minute),
            (6 * 60, Interval::FiveMinutes),
            (24 * 60, Interval::ThirtyMinutes),
            (7 * 24 * 60, Interval::Day),
        ] {
            let range = TimeRange {
                start: at(-LOOKBACK_MINUTES),
                end: at(minutes),
            };
            assert_eq!(activity_interval(range), wanted, "{minutes}");
        }
    }
}
