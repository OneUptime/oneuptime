//! A log level raised for a while, for one kind of service, from OneUptime Health >
//! Diagnostic Logs (#12835), as Node's `Types/AdminDashboard/RaisedLogLevel.ts`,
//! `Server/Utils/RaisedLogLevel.ts` and `RaisedLogLevelStore.ts` keep and apply it.
//!
//! A master admin raises one kind of service's level - the app, the workers, the
//! telemetry writers, the global probes or the global Runner - to DEBUG, INFO or WARN for
//! at most 4 hours. The server keeps the raise in Valkey (`log-level-<service>`); each app
//! process reads it every 10 seconds, a global probe and the global Runner from what their
//! check-in is answered with. Each hands it to [`apply_raised_log_level`], which logs at
//! the raised level until the raise's time is up and at `LOG_LEVEL` again then, whether or
//! not the raise is read again.
//!
//! A raise only ever adds lines: never fewer than `LOG_LEVEL` lets through, and
//! `LOG_LEVEL=OFF` still prints nothing. It raises OneUptime's own lines (the targets of
//! its crates, `ou_*` and `oneuptime*`): the libraries under them keep `LOG_LEVEL`, as
//! Node's raise reached its own logger and nothing else. The process says when it starts
//! logging at the raised level and when it goes back.
//!
//! The logs follow a raise only where [`crate::init_tracing`] set them up: they are
//! then filtered through a [`LogLevelSwitch`] ([`log_level_switch`]). Anywhere else
//! [`apply_raised_log_level`] says it changed nothing.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tracing::level_filters::LevelFilter;
use tracing_subscriber::filter::{filter_fn, FilterExt as _};
use tracing_subscriber::layer::Filter;
use tracing_subscriber::{reload, EnvFilter, Registry};

/// The kinds of service a raise is for (`RAISED_LOG_LEVEL_SERVICES`).
pub const RAISED_LOG_LEVEL_SERVICES: [&str; 5] =
    ["app", "worker", "telemetry-writer", "probe", "runner"];

/// The levels a service may be raised to: those that log more than ERROR
/// (`RAISED_LOG_LEVEL_NAMES`).
pub const RAISED_LOG_LEVEL_NAMES: [&str; 3] = ["DEBUG", "INFO", "WARN"];

/// The longest a raise may last (`MAX_RAISED_LOG_LEVEL_MINUTES`): DEBUG is easy to forget.
pub const MAX_RAISED_LOG_LEVEL_MINUTES: i64 = 240;

/// Where a raise is kept in Valkey, before its service (`GlobalCache("log-level", service)`).
pub const RAISED_LOG_LEVEL_KEY_PREFIX: &str = "log-level-";

/// How often an app process reads the raises (`RAISED_LOG_LEVEL_REFRESH_MS`).
pub const RAISED_LOG_LEVEL_REFRESH: Duration = Duration::from_secs(10);

/// The field of a probe's `/alive` answer and a Runner's heartbeat answer that carries the
/// raise for it (`RAISED_LOG_LEVEL_ANSWER_FIELD`).
pub const RAISED_LOG_LEVEL_ANSWER_FIELD: &str = "raisedLogLevel";

/// The targets a raise reaches: OneUptime's own crates (`ou_app`, `ou_probe`, ...) and
/// binaries (`oneuptime`, `oneuptime_runner`, ...). A directive's target matches every
/// target it starts.
const RAISED_TARGETS: [&str; 2] = ["ou_", "oneuptime"];

/// The field that marks a line for whoever runs OneUptime (Node's `OPERATOR_NOTICE`):
/// `tracing::info!(operator_notice = true, "...")`. Such a line is written at every
/// `LOG_LEVEL` but OFF: what the docs send people to the log for, as the progress of a
/// migration or a refused callback. Only for lines that are few by nature: it is no way
/// around `LOG_LEVEL`. The field itself is written nowhere.
pub(crate) const OPERATOR_NOTICE: &str = "operator_notice";

/// The switch for the logs of a process, and the filter to put under its lines: it lets
/// through what the switch does, and the lines marked for the operator ([`OPERATOR_NOTICE`]).
pub(crate) fn filter_of_lines(directives: &str) -> (LogLevelSwitch, impl Filter<Registry>) {
    let (switch, filter) = LogLevelSwitch::new(directives);
    let down_to = match switch.configured_level() {
        LevelFilter::OFF => LevelFilter::OFF,
        _ => LevelFilter::INFO,
    };
    let marked = filter_fn(move |line| {
        *line.level() <= down_to && line.fields().field(OPERATOR_NOTICE).is_some()
    });
    (switch, filter.or(marked.with_max_level_hint(down_to)))
}

/// The longest the end timer waits before it looks again (`MAX_END_TIMER_MS`).
const MAX_END_TIMER: Duration = Duration::from_secs(60 * 60);

/// A raise, as Node keeps it in Valkey and sends it in a check-in's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RaisedLogLevel {
    /// The kind of service it is for: one of [`RAISED_LOG_LEVEL_SERVICES`].
    pub service: String,
    /// The level it raises to: one of [`RAISED_LOG_LEVEL_NAMES`].
    pub level: String,
    /// When it was raised: ISO-8601, in UTC.
    pub raised_at: String,
    /// When it goes back by itself: ISO-8601, in UTC.
    pub until: String,
    /// The master admin who raised it, when known; never sent to a probe or a Runner.
    #[serde(default)]
    pub raised_by_user_id: Option<String>,
}

impl RaisedLogLevel {
    /// A raise for `service` to `level`, from `now` for `minutes`, by `raised_by_user_id`.
    pub fn new(
        service: &str,
        level: &str,
        now: DateTime<Utc>,
        minutes: i64,
        raised_by_user_id: Option<String>,
    ) -> Self {
        Self {
            service: service.to_string(),
            level: level.to_string(),
            raised_at: iso(now),
            until: iso(now + chrono::Duration::minutes(minutes)),
            raised_by_user_id,
        }
    }

    /// The raise `value` is, as stored or sent, or `None` when it is not one
    /// (`parseRaisedLogLevel`): a value from an older or newer server, or none at all,
    /// raises nothing, and nor does one said to last longer than a raise may.
    pub fn parse(value: &Value) -> Option<Self> {
        let record = value.as_object()?;
        let service = record.get("service")?.as_str()?;
        let level = record.get("level")?.as_str()?;
        if !RAISED_LOG_LEVEL_SERVICES.contains(&service) || !RAISED_LOG_LEVEL_NAMES.contains(&level)
        {
            return None;
        }
        let raised_at = record.get("raisedAt")?.as_str()?;
        let until = record.get("until")?.as_str()?;
        let lasts = parse_instant(until)? - parse_instant(raised_at)?;
        if lasts <= chrono::Duration::zero()
            || lasts > chrono::Duration::minutes(MAX_RAISED_LOG_LEVEL_MINUTES)
        {
            return None;
        }
        Some(Self {
            service: service.to_string(),
            level: level.to_string(),
            raised_at: raised_at.to_string(),
            until: until.to_string(),
            raised_by_user_id: record
                .get("raisedByUserId")
                .and_then(Value::as_str)
                .map(str::to_string),
        })
    }

    /// The raise of `service` that `stored` is, as it is kept under
    /// [`RAISED_LOG_LEVEL_KEY_PREFIX`] and the service.
    pub fn stored_for(service: &str, stored: &str) -> Option<Self> {
        Self::parse(&serde_json::from_str(stored).ok()?).filter(|raise| raise.service == service)
    }

    /// The raise a probe's `/alive` answer or a Runner's heartbeat answer carries, or
    /// `None` for none (`readRaisedLogLevelFromAnswer`).
    pub fn from_answer(answer: &Value) -> Option<Self> {
        Self::parse(answer.get(RAISED_LOG_LEVEL_ANSWER_FIELD)?)
    }

    /// Whether it still holds at `now`: until its time is up (`isRaisedLogLevelActive`).
    pub fn is_active(&self, now: DateTime<Utc>) -> bool {
        parse_instant(&self.until).is_some_and(|until| until > now)
    }

    /// What a check-in is answered with for it (`raisedLogLevelAnswer`'s field): who
    /// raised it stays on the server.
    pub fn answer(&self) -> Value {
        json!({
            "service": self.service,
            "level": self.level,
            "raisedAt": self.raised_at,
            "until": self.until,
            "raisedByUserId": Value::Null,
        })
    }

    /// The level it raises to.
    pub fn level_filter(&self) -> LevelFilter {
        level_of(&self.level).unwrap_or(LevelFilter::INFO)
    }

    /// What the log lines call its service (`RAISED_LOG_LEVEL_SERVICE_NAMES`).
    pub fn service_name(&self) -> &str {
        match self.service.as_str() {
            "telemetry-writer" => "telemetry writer",
            "probe" => "global probes",
            "runner" => "global Runner",
            other => other,
        }
    }

    fn until_instant(&self) -> Option<DateTime<Utc>> {
        parse_instant(&self.until)
    }
}

/// The kinds of service a process of `app_role` is (`raisedLogLevelServicesOf`): a
/// worker is the workers, a telemetry writer the telemetry writers, and any other the app
/// - and the workers too when it runs the queues' consumers.
pub fn services_of(app_role: &str, runs_queue_workers: bool) -> Vec<&'static str> {
    match app_role.trim().to_ascii_lowercase().as_str() {
        "worker" | "critical-worker" => vec!["worker"],
        "telemetry-writer" => vec!["telemetry-writer"],
        _ if runs_queue_workers => vec!["app", "worker"],
        _ => vec!["app"],
    }
}

/// The raise a process of `services` logs at, of `raises`, at `now` (`raiseFor`): the
/// most verbose that holds, the first of them when two raise to the same level.
pub fn raise_for(
    raises: &[RaisedLogLevel],
    services: &[&str],
    now: DateTime<Utc>,
) -> Option<RaisedLogLevel> {
    let mut chosen: Option<&RaisedLogLevel> = None;
    for raise in raises {
        if !services.contains(&raise.service.as_str()) || !raise.is_active(now) {
            continue;
        }
        match chosen {
            Some(held) if raise.level_filter() <= held.level_filter() => {}
            _ => chosen = Some(raise),
        }
    }
    chosen.cloned()
}

/// The level a `LOG_LEVEL` name stands for (`parseConfigLogLevel`), or `None`.
pub fn level_of(name: &str) -> Option<LevelFilter> {
    match name.trim().to_ascii_uppercase().as_str() {
        "TRACE" => Some(LevelFilter::TRACE),
        "DEBUG" => Some(LevelFilter::DEBUG),
        "INFO" => Some(LevelFilter::INFO),
        "WARN" | "WARNING" => Some(LevelFilter::WARN),
        "ERROR" => Some(LevelFilter::ERROR),
        "OFF" => Some(LevelFilter::OFF),
        _ => None,
    }
}

/// The `LOG_LEVEL` name of `level`.
pub fn level_name(level: LevelFilter) -> &'static str {
    if level == LevelFilter::TRACE {
        "TRACE"
    } else if level == LevelFilter::DEBUG {
        "DEBUG"
    } else if level == LevelFilter::INFO {
        "INFO"
    } else if level == LevelFilter::WARN {
        "WARN"
    } else if level == LevelFilter::ERROR {
        "ERROR"
    } else {
        "OFF"
    }
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn parse_instant(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw.trim())
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

/// What applying a raise did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RaiseApplied {
    /// The logs now let through the raise's level, until its time is up.
    Raised,
    /// The raise holds, but `LOG_LEVEL` lets as much through already: nothing changed.
    AlreadyAsVerbose,
    /// No raise holds: the logs let through what `LOG_LEVEL` does.
    Configured,
    /// The same raise as before, or none again: nothing changed.
    Unchanged,
    /// This process's logs were not set up to follow a raise ([`crate::init_tracing`]
    /// did not set them up): nothing changed.
    NotSwitchable,
}

/// The filter of a process's logs, which a raise changes while it lasts: what
/// [`crate::init_tracing`] puts under the logs' lines. Clones share it.
#[derive(Clone)]
pub struct LogLevelSwitch {
    inner: Arc<SwitchInner>,
}

struct SwitchInner {
    handle: reload::Handle<EnvFilter, Registry>,
    /// The filter's directives as configured (`RUST_LOG`, or `LOG_LEVEL`).
    base: String,
    /// The most `base` lets through.
    configured: LevelFilter,
    applied: Mutex<Applied>,
}

#[derive(Default)]
struct Applied {
    raise: Option<RaisedLogLevel>,
    /// Counts the raises applied, so an end timer set for an earlier one does nothing.
    generation: u64,
}

impl std::fmt::Debug for LogLevelSwitch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LogLevelSwitch")
            .field("base", &self.inner.base)
            .field("applied", &self.inner.applied.lock().raise)
            .finish()
    }
}

impl LogLevelSwitch {
    /// A switch over a filter letting through what the `base` directives do (an
    /// `EnvFilter`'s, as [`crate::log_filter`] reads `RUST_LOG` and `LOG_LEVEL`), and the
    /// layer that filters through it, to put under the logs' lines. Directives that
    /// cannot be read let through INFO.
    pub fn new(base: &str) -> (Self, reload::Layer<EnvFilter, Registry>) {
        let filter = EnvFilter::try_new(base).unwrap_or_else(|_| EnvFilter::new("info"));
        let base = if EnvFilter::try_new(base).is_ok() {
            base.to_string()
        } else {
            "info".to_string()
        };
        let configured = filter.max_level_hint().unwrap_or(LevelFilter::TRACE);
        let (layer, handle) = reload::Layer::new(filter);
        let inner = SwitchInner {
            handle,
            base,
            configured,
            applied: Mutex::new(Applied::default()),
        };
        (
            Self {
                inner: Arc::new(inner),
            },
            layer,
        )
    }

    /// The level `LOG_LEVEL` (or `RUST_LOG`) lets through, at most.
    pub fn configured_level(&self) -> LevelFilter {
        self.inner.configured
    }

    /// The level OneUptime's lines are let through at now: the raise's while one holds
    /// that logs more than `LOG_LEVEL`, else `LOG_LEVEL`'s.
    pub fn current_level(&self) -> LevelFilter {
        let applied = self.inner.applied.lock();
        match &applied.raise {
            Some(raise) if self.raises_more(raise) => raise.level_filter(),
            _ => self.inner.configured,
        }
    }

    /// The raise applied, while it holds.
    #[cfg(any(test, feature = "testing"))]
    pub fn applied(&self) -> Option<RaisedLogLevel> {
        self.inner
            .applied
            .lock()
            .raise
            .clone()
            .filter(|raise| raise.is_active(Utc::now()))
    }

    fn raises_more(&self, raise: &RaisedLogLevel) -> bool {
        self.inner.configured != LevelFilter::OFF && raise.level_filter() > self.inner.configured
    }

    /// Logs at `raise`'s level until its time is up, or at `LOG_LEVEL` when it is `None`
    /// or over (`applyRaisedLogLevel`), and says so when that changes; the same raise
    /// again changes nothing.
    pub fn apply(&self, raise: Option<&RaisedLogLevel>) -> RaiseApplied {
        let now = Utc::now();
        let active = raise.filter(|raise| raise.is_active(now)).cloned();
        let mut applied = self.inner.applied.lock();
        if same_raise(active.as_ref(), applied.raise.as_ref()) {
            return RaiseApplied::Unchanged;
        }
        applied.generation = applied.generation.wrapping_add(1);
        let previous = std::mem::replace(&mut applied.raise, active.clone());
        let generation = applied.generation;
        drop(applied);
        let configured = level_name(self.inner.configured);
        let Some(active) = active else {
            if let Some(previous) = previous {
                // Said before the filter goes back, so that it is let through.
                tracing::info!(
                    operator_notice = true,
                    "Logging at LOG_LEVEL={configured} again: the log level of the {} is no longer raised to {}.",
                    previous.service_name(),
                    previous.level
                );
            }
            self.reload(None);
            return RaiseApplied::Configured;
        };
        self.schedule_end(&active, generation, now);
        if self.raises_more(&active) {
            self.reload(Some(active.level_filter()));
            tracing::info!(
                operator_notice = true,
                "Logging at {} until {}, not LOG_LEVEL={configured}: the log level of the {} is raised in OneUptime Health > Diagnostic Logs. It goes back by itself then.",
                active.level,
                active.until,
                active.service_name()
            );
            RaiseApplied::Raised
        } else {
            self.reload(None);
            tracing::info!(
                operator_notice = true,
                "The log level of the {} is raised to {} until {} in OneUptime Health > Diagnostic Logs: LOG_LEVEL={configured} logs as much already, so this process logs as it did.",
                active.service_name(),
                active.level,
                active.until
            );
            RaiseApplied::AlreadyAsVerbose
        }
    }

    /// Lets OneUptime's lines through at `raised` and the rest at the configured
    /// directives; only those for `None`.
    fn reload(&self, raised: Option<LevelFilter>) {
        let directives = match raised {
            Some(level) => {
                let level = level_name(level).to_ascii_lowercase();
                let mut directives = self.inner.base.clone();
                for target in RAISED_TARGETS {
                    directives.push_str(&format!(",{target}={level}"));
                }
                directives
            }
            None => self.inner.base.clone(),
        };
        let filter = EnvFilter::try_new(&directives).unwrap_or_else(|_| EnvFilter::new("info"));
        if let Err(error) = self.inner.handle.reload(filter) {
            tracing::warn!(%error, "Could not change the log level of this process.");
        }
    }

    /// Goes back to `LOG_LEVEL` when `raise`'s time is up, unless another raise was
    /// applied since (`scheduleEnd`). A timer that fires early waits again.
    fn schedule_end(&self, raise: &RaisedLogLevel, generation: u64, now: DateTime<Utc>) {
        let wait = raise
            .until_instant()
            .and_then(|until| (until - now).to_std().ok())
            .unwrap_or_default()
            .min(MAX_END_TIMER);
        let switch = self.clone();
        let raise = raise.clone();
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(async move {
                    tokio::time::sleep(wait).await;
                    switch.end_if_over(&raise, generation);
                });
            }
            Err(_) => {
                std::thread::spawn(move || {
                    std::thread::sleep(wait);
                    switch.end_if_over(&raise, generation);
                });
            }
        }
    }

    fn end_if_over(&self, raise: &RaisedLogLevel, generation: u64) {
        let now = Utc::now();
        {
            let applied = self.inner.applied.lock();
            if applied.generation != generation {
                return;
            }
        }
        if raise.is_active(now) {
            self.schedule_end(raise, generation, now);
            return;
        }
        self.apply(Some(raise));
    }
}

fn same_raise(left: Option<&RaisedLogLevel>, right: Option<&RaisedLogLevel>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => {
            left.service == right.service && left.level == right.level && left.until == right.until
        }
        (None, None) => true,
        _ => false,
    }
}

static SWITCH: OnceLock<LogLevelSwitch> = OnceLock::new();

/// Makes `switch` the one [`apply_raised_log_level`] applies raises through: once per
/// process, as its logs are set up. False when one was set already.
pub fn install_log_level_switch(switch: LogLevelSwitch) -> bool {
    SWITCH.set(switch).is_ok()
}

/// The switch of this process's logs, when [`crate::init_tracing`] set them up.
pub fn log_level_switch() -> Option<&'static LogLevelSwitch> {
    SWITCH.get()
}

/// Logs at `raise`'s level until its time is up, or at `LOG_LEVEL` for `None` (Node's
/// `applyRaisedLogLevel`), through this process's [`log_level_switch`]; changes nothing
/// where the logs were not set up to follow a raise.
pub fn apply_raised_log_level(raise: Option<&RaisedLogLevel>) -> RaiseApplied {
    match log_level_switch() {
        Some(switch) => switch.apply(raise),
        None => RaiseApplied::NotSwitchable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as ChronoDuration;
    use tracing_subscriber::layer::SubscriberExt;

    #[test]
    fn level_parsing_service_names_debug_and_raise_transitions() {
        for (raw, expected_name) in [
            ("TRACE", "TRACE"),
            ("DEBUG", "DEBUG"),
            ("INFO", "INFO"),
            ("WARN", "WARN"),
            ("ERROR", "ERROR"),
            ("OFF", "OFF"),
        ] {
            let parsed = level_of(raw);
            assert_eq!(parsed.map(level_name), Some(expected_name));
        }
        assert_eq!(level_of("BOGUS"), None);

        let now = Utc::now();
        for (svc, label) in [
            ("telemetry-writer", "telemetry writer"),
            ("probe", "global probes"),
            ("runner", "global Runner"),
            ("app", "app"),
        ] {
            let r = RaisedLogLevel {
                service: svc.to_string(),
                level: "DEBUG".to_string(),
                until: (now + ChronoDuration::minutes(5)).to_rfc3339(),
                raised_at: now.to_rfc3339(),
                raised_by_user_id: None,
            };
            assert_eq!(r.service_name(), label);
        }

        // Install a tracing subscriber so operator_notice! logs execute and cover all branches.
        let (switch, layer) = LogLevelSwitch::new("[[invalid");
        assert!(format!("{switch:?}").contains("LogLevelSwitch"));
        let subscriber = tracing_subscriber::Registry::default().with(layer);
        tracing::subscriber::with_default(subscriber, || {
            let debug_raise = RaisedLogLevel {
                service: "probe".to_string(),
                level: "DEBUG".to_string(),
                until: (now + ChronoDuration::minutes(10)).to_rfc3339(),
                raised_at: now.to_rfc3339(),
                raised_by_user_id: None,
            };
            assert_eq!(switch.apply(Some(&debug_raise)), RaiseApplied::Raised);
            // Calling end_if_over while still active reschedules without clearing;
            // calling with stale generation returns early.
            let gen = switch.inner.applied.lock().generation;
            switch.end_if_over(&debug_raise, gen.wrapping_add(99));
            switch.end_if_over(&debug_raise, gen);
            assert_eq!(switch.apply(None), RaiseApplied::Configured);

            let (trace_switch, trace_layer) = LogLevelSwitch::new("trace");
            let trace_sub = tracing_subscriber::Registry::default().with(trace_layer);
            tracing::subscriber::with_default(trace_sub, || {
                assert_eq!(
                    trace_switch.apply(Some(&debug_raise)),
                    RaiseApplied::AlreadyAsVerbose
                );
            });
            // Dropping the subscriber before reload causes reload error warning branch.
            assert_eq!(trace_switch.apply(None), RaiseApplied::Configured);
        });
    }
}
