//! What an evaluation did, or did not and why, in the words of the monitor's log
//! (`MonitorIncident`, `MonitorAlert`, `MonitorResource`). The Dashboard has each of these
//! sentences in every language under its English, so each is spelled out as it is there.

use crate::evaluation_summary::{MonitorEvaluationEvent, MonitorEvaluationEventType as EventType};
use crate::grouping::WHOLE_MONITOR_FINGERPRINT;
use crate::probe_agreement::ProbeAgreementResult;
use crate::records::{
    DependencySuppression, NamedRecord, RecordKind, MAX_SERIES_RECORDS_PER_EVALUATION,
};
use chrono::{DateTime, Utc};
use ou_monitor_text::evaluation_sentence::{EvaluationSentence, EvaluationText, SentenceValue};

/// How many parents a sentence names one by one: a reader takes no more values in one.
const MAX_PARENTS_AS_VALUES: usize = 30;

/// Why a record resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResolvedBy {
    /// Its criteria is not met any more.
    Recovery,
    /// A request reported the value that it is about recovered.
    ReportedValue,
    /// A request without a value to group by reported a recovery.
    ReportedMonitor,
    /// A log arrived that resolves its group.
    Log,
}

/// Why a criteria that is met opened no record of a kind.
#[derive(Debug, Clone, Copy)]
pub(crate) enum NotOpened<'a> {
    /// This server opens none on its own.
    TurnedOff,
    NoTitle,
    NoSeverity,
    /// `series` is the series' name, when the record is about one.
    AlreadyOpen {
        record: &'a NamedRecord,
        series: Option<&'a str>,
    },
    /// Of the monitor as a whole, or of one series.
    Parents(&'a DependencySuppression),
    /// What the monitor watches: "the database 2f… this monitor watches is".
    MonitorInMaintenance(&'a str),
    SeriesInMaintenance,
    /// An earlier criteria of the same check has it already.
    EarlierBand {
        criteria: Option<&'a str>,
        series: Option<&'a str>,
    },
    Failed(&'a str),
}

/// What an event about an incident or an alert is about.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RecordEvent<'a> {
    pub(crate) kind: RecordKind,
    pub(crate) criteria_id: Option<&'a str>,
    /// The fingerprint of its series; none for the whole monitor, and for a record that stands
    /// for many series.
    pub(crate) series: Option<&'a str>,
    pub(crate) at: DateTime<Utc>,
}

impl RecordEvent<'_> {
    /// `stands_for` is how many series a record stands for that got none of their own.
    pub(crate) fn opened(
        self,
        record: &NamedRecord,
        criteria: Option<&str>,
        stands_for: Option<usize>,
    ) -> MonitorEvaluationEvent {
        let (title, message) = match (self.kind, stands_for) {
            (RecordKind::Incident, None) => (
                "Incident created: {{title}}",
                "Incident triggered from criteria \"{{criteria}}\".",
            ),
            (RecordKind::Alert, None) => (
                "Alert created: {{title}}",
                "Alert triggered from criteria \"{{criteria}}\".",
            ),
            (RecordKind::Incident, Some(_)) => (
                "Incident created: {{title}}",
                "Incident triggered from criteria \"{{criteria}}\" for {{count}} more series: an \
                 evaluation opens at most {{limit}} incidents of a criteria at once, and this one \
                 stands for the rest.",
            ),
            (RecordKind::Alert, Some(_)) => (
                "Alert created: {{title}}",
                "Alert triggered from criteria \"{{criteria}}\" for {{count}} more series: an \
                 evaluation opens at most {{limit}} alerts of a criteria at once, and this one \
                 stands for the rest.",
            ),
        };
        let mut message =
            EvaluationSentence::new(message).with("criteria", criteria_name(criteria));
        if let Some(count) = stands_for {
            message = message
                .with("count", count.to_string())
                .with("limit", MAX_SERIES_RECORDS_PER_EVALUATION.to_string());
        }
        let event_type = match self.kind {
            RecordKind::Incident => EventType::IncidentCreated,
            RecordKind::Alert => EventType::AlertCreated,
        };
        MonitorEvaluationEvent {
            at: record.created_at.or(Some(self.at)),
            ..self.about(record, event_type, title, message)
        }
    }

    pub(crate) fn resolved(self, record: &NamedRecord, by: ResolvedBy) -> MonitorEvaluationEvent {
        let (event_type, title) = match self.kind {
            RecordKind::Incident => (EventType::IncidentResolved, "Incident resolved: {{title}}"),
            RecordKind::Alert => (EventType::AlertResolved, "Alert resolved: {{title}}"),
        };
        let message = match (self.kind, by) {
            (RecordKind::Incident, ResolvedBy::Recovery) => {
                "Incident auto-resolved because autoresolve is enabled for this criteria."
            }
            (RecordKind::Alert, ResolvedBy::Recovery) => {
                "Alert auto-resolved because autoresolve is enabled for this criteria."
            }
            (RecordKind::Incident, ResolvedBy::ReportedValue) => {
                "Incident auto-resolved because the incoming payload reported this key as resolved."
            }
            (RecordKind::Alert, ResolvedBy::ReportedValue) => {
                "Alert auto-resolved because the incoming payload reported this key as resolved."
            }
            (RecordKind::Incident, ResolvedBy::ReportedMonitor) => {
                "Incident auto-resolved because a request with no value to group by reported \
                 recovered."
            }
            (RecordKind::Alert, ResolvedBy::ReportedMonitor) => {
                "Alert auto-resolved because a request with no value to group by reported \
                 recovered."
            }
            (RecordKind::Incident, ResolvedBy::Log) => {
                "Incident auto-resolved because a log that resolves its group arrived."
            }
            (RecordKind::Alert, ResolvedBy::Log) => {
                "Alert auto-resolved because a log that resolves its group arrived."
            }
        };
        self.about(record, event_type, title, EvaluationSentence::new(message))
    }

    /// A request reported it recovered, and its criteria does not resolve what it opened.
    pub(crate) fn left_open(self, record: &NamedRecord) -> MonitorEvaluationEvent {
        let (title, message) = match self.kind {
            RecordKind::Incident => (
                "Incident left open: {{title}}",
                "A request reported this incident recovered, but Auto Resolve Incident is off in \
                 its criteria, so the incident stays open. Turn on Auto Resolve Incident, under \
                 More fields in the criteria's incident, to resolve it on recovery.",
            ),
            RecordKind::Alert => (
                "Alert left open: {{title}}",
                "A request reported this alert recovered, but Auto Resolve Alert is off in its \
                 criteria, so the alert stays open. Turn on Auto Resolve Alert, under More fields \
                 in the criteria's alert, to resolve it on recovery.",
            ),
        };
        self.about_open(record, title, EvaluationSentence::new(message))
    }

    /// Nothing was opened, for the reason `why`.
    pub(crate) fn not_opened(self, why: NotOpened<'_>) -> MonitorEvaluationEvent {
        let is_incident = self.kind == RecordKind::Incident;
        let either = |incident: &'static str, alert: &'static str| {
            EvaluationSentence::new(if is_incident { incident } else { alert })
        };
        let skipped = either("Incident creation skipped", "Alert creation skipped");
        let (title, message): (EvaluationSentence, EvaluationText) = match why {
            NotOpened::TurnedOff => (
                skipped,
                either(
                    "Automatic incident creation is disabled by environment configuration.",
                    "Automatic alert creation is disabled by environment configuration.",
                )
                .into(),
            ),
            NotOpened::NoTitle => (
                skipped,
                either(
                    "Skipped creating an incident because the incident title is blank.",
                    "Skipped creating an alert because the alert title is blank.",
                )
                .into(),
            ),
            NotOpened::NoSeverity => (
                skipped,
                either(
                    "Skipped creating an incident because the project has no incident severity \
                     configured.",
                    "Skipped creating an alert because the project has no alert severity \
                     configured.",
                )
                .into(),
            ),
            NotOpened::AlreadyOpen { record, series } => {
                let title = match self.kind {
                    RecordKind::Incident => "Incident already active: {{title}}",
                    RecordKind::Alert => "Alert already active: {{title}}",
                };
                return self.about_open(record, title, self.already_open(series));
            }
            NotOpened::Parents(suppression) => (
                either(
                    "Incident suppressed by monitor dependency",
                    "Alert suppressed by monitor dependency",
                ),
                self.kept_by_parents(suppression).into(),
            ),
            NotOpened::MonitorInMaintenance(watched) => {
                let title = either(
                    "Incident suppressed by scheduled maintenance",
                    "Alert suppressed by scheduled maintenance",
                );
                let noun = self.kind.noun();
                let message = format!("Skipped creating {noun}s because {watched} under an active scheduled maintenance window. This monitor's status still updates normally; open {noun}s still auto-resolve.");
                (title, message.into())
            }
            NotOpened::SeriesInMaintenance => (
                either(
                    "Incident suppressed by scheduled maintenance",
                    "Alert suppressed by scheduled maintenance",
                ),
                either(
                    "Skipped creating an incident because the resource for this series is under \
                     an active scheduled maintenance window.",
                    "Skipped creating an alert because the resource for this series is under an \
                     active scheduled maintenance window.",
                )
                .into(),
            ),
            NotOpened::EarlierBand { criteria, series } => (
                either(
                    "Incident left to \"{{criteria}}\"",
                    "Alert left to \"{{criteria}}\"",
                )
                .with("criteria", criteria_name(criteria)),
                self.left_to_earlier(criteria, series).into(),
            ),
            NotOpened::Failed(error) => {
                let message = match self.series_of_event() {
                    Some(series) => either(
                        "Could not create an incident for series {{series}}: {{error}}",
                        "Could not create an alert for series {{series}}: {{error}}",
                    )
                    .with("series", series),
                    None => either(
                        "Could not create an incident: {{error}}",
                        "Could not create an alert: {{error}}",
                    ),
                };
                (
                    either("Incident creation failed", "Alert creation failed"),
                    message.with("error", error).into(),
                )
            }
        };
        self.event(self.skipped(), title, message)
    }

    fn already_open(self, series: Option<&str>) -> EvaluationSentence {
        match (self.kind, series) {
            (RecordKind::Incident, Some(series)) => EvaluationSentence::new(
                "Skipped creating a new incident because an active incident exists for this \
                 criteria and series ({{series}}).",
            )
            .with("series", series),
            (RecordKind::Incident, None) => EvaluationSentence::new(
                "Skipped creating a new incident because an active incident exists for this \
                 criteria.",
            ),
            (RecordKind::Alert, Some(series)) => EvaluationSentence::new(
                "Skipped creating a new alert because an active alert exists for this criteria \
                 and series ({{series}}).",
            )
            .with("series", series),
            (RecordKind::Alert, None) => EvaluationSentence::new(
                "Skipped creating a new alert because an active alert exists for this criteria.",
            ),
        }
    }

    fn kept_by_parents(self, suppression: &DependencySuppression) -> EvaluationSentence {
        let message = match (self.kind, self.series_of_event()) {
            (RecordKind::Incident, None) => {
                "Skipped creating incidents because {{reason}}. This monitor's status still \
                 updates normally; open incidents still auto-resolve."
            }
            (RecordKind::Alert, None) => {
                "Skipped creating alerts because {{reason}}. This monitor's status still updates \
                 normally; open alerts still auto-resolve."
            }
            (RecordKind::Incident, Some(_)) => {
                "Skipped creating an incident for this series because {{reason}}. This monitor's \
                 status still updates normally; open incidents still auto-resolve."
            }
            (RecordKind::Alert, Some(_)) => {
                "Skipped creating an alert for this series because {{reason}}. This monitor's \
                 status still updates normally; open alerts still auto-resolve."
            }
        };
        EvaluationSentence::new(message).with("reason", parents_in_the_way(suppression))
    }

    fn left_to_earlier(self, criteria: Option<&str>, series: Option<&str>) -> EvaluationSentence {
        let message = match (self.kind, series) {
            (RecordKind::Incident, Some(series)) => EvaluationSentence::new(
                "Skipped creating an incident for this series ({{series}}) because \
                 \"{{criteria}}\", listed before this criteria, checks the same thing and matched \
                 it too. A series in two bands of one check gets one incident, from the first.",
            )
            .with("series", series),
            (RecordKind::Alert, Some(series)) => EvaluationSentence::new(
                "Skipped creating an alert for this series ({{series}}) because \
                 \"{{criteria}}\", listed before this criteria, checks the same thing and matched \
                 it too. A series in two bands of one check gets one alert, from the first.",
            )
            .with("series", series),
            (RecordKind::Incident, None) => EvaluationSentence::new(
                "Skipped creating an incident because \"{{criteria}}\", listed before this \
                 criteria, checks the same thing and matched too. Two bands of one check open one \
                 incident, from the first.",
            ),
            (RecordKind::Alert, None) => EvaluationSentence::new(
                "Skipped creating an alert because \"{{criteria}}\", listed before this criteria, \
                 checks the same thing and matched too. Two bands of one check open one alert, \
                 from the first.",
            ),
        };
        message.with("criteria", criteria_name(criteria))
    }

    fn skipped(self) -> EventType {
        match self.kind {
            RecordKind::Incident => EventType::IncidentSkipped,
            RecordKind::Alert => EventType::AlertSkipped,
        }
    }

    /// The series an event names, so that a record about another one leaves it out.
    fn series_of_event(&self) -> Option<&str> {
        self.series
            .filter(|series| !series.is_empty() && *series != WHOLE_MONITOR_FINGERPRINT)
    }

    /// What became of an email that opened no record of its own; `record` is what it is about, when
    /// there is one.
    pub(crate) fn of_email(
        self,
        record: Option<&NamedRecord>,
        title: String,
        message: String,
    ) -> MonitorEvaluationEvent {
        let event = self.event(self.skipped(), title, message);
        match record {
            Some(record) => self.opened_before(record, self.related_to(record, event)),
            None => event,
        }
    }

    fn event(
        self,
        event_type: EventType,
        title: impl Into<EvaluationText>,
        message: impl Into<EvaluationText>,
    ) -> MonitorEvaluationEvent {
        MonitorEvaluationEvent {
            related_criteria_id: self.criteria_id.map(str::to_string),
            series_fingerprint: self.series_of_event().map(str::to_string),
            ..MonitorEvaluationEvent::new(event_type, title, message, self.at)
        }
    }

    /// What was not done because of `record`, which was open before.
    fn about_open(
        self,
        record: &NamedRecord,
        title: &'static str,
        message: EvaluationSentence,
    ) -> MonitorEvaluationEvent {
        let event = self.about(record, self.skipped(), title, message);
        self.opened_before(record, event)
    }

    /// An event about `record`, which `title` names.
    fn about(
        self,
        record: &NamedRecord,
        event_type: EventType,
        title: &'static str,
        message: EvaluationSentence,
    ) -> MonitorEvaluationEvent {
        let title = EvaluationSentence::new(title).with("title", self.name_of(record));
        self.related_to(record, self.event(event_type, title, message))
    }

    /// What a title names `record` by. For a private one that is what it is, in the language of
    /// each reader, and its number.
    fn name_of(self, record: &NamedRecord) -> SentenceValue {
        let told = record.told(self.kind);
        if !told.is_private() {
            return record.name(self.kind).into();
        }
        let what = SentenceValue::term_in_sentence(match self.kind {
            RecordKind::Incident => "Private Incident",
            RecordKind::Alert => "Private Alert",
        });
        match told.number() {
            "" => what,
            number => EvaluationSentence::new("{{what}} {{number}}")
                .with("what", what)
                .with("number", number.to_string())
                .into(),
        }
    }

    fn related_to(
        self,
        record: &NamedRecord,
        mut event: MonitorEvaluationEvent,
    ) -> MonitorEvaluationEvent {
        let id = Some(record.id.to_string());
        let (number, prefixed) = (record.number, record.number_with_prefix.clone());
        match self.kind {
            RecordKind::Incident => {
                event.related_incident_id = id;
                event.related_incident_number = number;
                event.related_incident_number_with_prefix = prefixed;
            }
            RecordKind::Alert => {
                event.related_alert_id = id;
                event.related_alert_number = number;
                event.related_alert_number_with_prefix = prefixed;
            }
        }
        event
    }

    /// The event with the time `record` was opened, which this evaluation did not do.
    fn opened_before(
        self,
        record: &NamedRecord,
        mut event: MonitorEvaluationEvent,
    ) -> MonitorEvaluationEvent {
        match self.kind {
            RecordKind::Incident => event.related_incident_created_at = record.created_at,
            RecordKind::Alert => event.related_alert_created_at = record.created_at,
        }
        event
    }
}

/// Why the monitor's status changed.
#[derive(Debug, Clone, Copy)]
pub(crate) enum StatusChangedBy<'a> {
    /// A criteria that sets it, by its id and its name.
    Criteria(Option<&'a str>, Option<&'a str>),
    /// No criteria that sets one was met: it went back to its default status. `is_met` says
    /// whether another one was.
    Nothing { is_met: bool },
    /// The step that led it to a worse status is better now: it took the worst of the others.
    OtherSteps,
}

/// The monitor's status changed to `status`, when its name is known.
pub(crate) fn status_changed(
    status: Option<&str>,
    by: StatusChangedBy<'_>,
    at: DateTime<Utc>,
) -> MonitorEvaluationEvent {
    let (title, message, criteria_id) = match by {
        StatusChangedBy::Criteria(id, name) => {
            let message = match status {
                Some(_) => EvaluationSentence::new(
                    "Monitor status changed to \"{{status}}\" because criteria \"{{criteria}}\" was \
                     met.",
                ),
                None => EvaluationSentence::new(
                    "Monitor status changed because criteria \"{{criteria}}\" was met.",
                ),
            };
            let message = message.with("criteria", criteria_name(name));
            ("Monitor status updated", message, id)
        }
        StatusChangedBy::Nothing { is_met } => {
            let message = EvaluationSentence::new(match (status, is_met) {
                (Some(_), true) => {
                    "Monitor status reverted to \"{{status}}\" because no criteria that changes the \
                     status was met."
                }
                (None, true) => {
                    "Monitor status reverted to its default state because no criteria that changes \
                     the status was met."
                }
                (Some(_), false) => {
                    "Monitor status reverted to \"{{status}}\" because no monitoring criteria were \
                     met."
                }
                (None, false) => {
                    "Monitor status reverted to its default state because no monitoring criteria \
                     were met."
                }
            });
            ("Monitor status reverted", message, None)
        }
        StatusChangedBy::OtherSteps => {
            let message = EvaluationSentence::new(match status {
                Some(_) => {
                    "Monitor status changed to \"{{status}}\", the worst status of the monitor's \
                     other steps."
                }
                None => "Monitor status changed to the worst status of the monitor's other steps.",
            });
            ("Monitor status updated", message, None)
        }
    };
    let message = match status {
        Some(status) => message.with("status", status),
        None => message,
    };
    let title = EvaluationSentence::new(title);
    MonitorEvaluationEvent {
        related_criteria_id: criteria_id.map(str::to_string),
        ..MonitorEvaluationEvent::new(EventType::MonitorStatusChanged, title, message, at)
    }
}

/// What the monitor waits for, off its default status, while no criteria sets one.
#[derive(Debug, Clone, Copy)]
pub(crate) enum StatusKeptFor<'a> {
    /// Series that have not met a criteria that brings the monitor back yet: the names of the
    /// first, and how many more there are.
    Series { names: &'a str, more: usize },
    /// Such series, of which the check read none.
    UnreadSeries,
    /// Series that have gone silent, when no criteria brings the monitor back.
    SilentSeries { names: &'a str, more: usize },
    /// The names of the criteria that bring it back, when they have any. `is_met` says whether a
    /// criteria that sets no status was met.
    Criteria { names: &'a [&'a str], is_met: bool },
    /// Another of its steps, by its place among them, which led it to a worse status when it was
    /// last checked, and the name of the criteria that did.
    WorseStep {
        number: usize,
        criteria: Option<&'a str>,
    },
}

pub(crate) fn status_kept(
    kept_for: StatusKeptFor<'_>,
    at: DateTime<Utc>,
) -> MonitorEvaluationEvent {
    let message = match kept_for {
        StatusKeptFor::Series { names, more } => EvaluationSentence::new(
            "The monitor keeps its status: it waits for {{series}} to meet a criteria that brings \
             it back.",
        )
        .with("series", and_more(names, more)),
        StatusKeptFor::UnreadSeries => EvaluationSentence::new(
            "The monitor keeps its status: this check read none of the series it waits for.",
        ),
        StatusKeptFor::SilentSeries { names, more } => EvaluationSentence::new(
            "The monitor keeps its status: nothing is heard of {{series}}, so nobody knows \
             whether it has recovered.",
        )
        .with("series", and_more(names, more)),
        StatusKeptFor::Criteria { names, is_met } => {
            let message = EvaluationSentence::new(match (names, is_met) {
                ([], false) => {
                    "The monitor keeps its status: no criteria matched, and it comes back only \
                     when a criteria that brings it back is met."
                }
                ([], true) => {
                    "The monitor keeps its status: no criteria that changes the status matched, \
                     and it comes back only when a criteria that brings it back is met."
                }
                (_, false) => {
                    "The monitor keeps its status: no criteria matched, and it comes back only \
                     when \"{{criteria}}\" is met."
                }
                (_, true) => {
                    "The monitor keeps its status: no criteria that changes the status matched, \
                     and it comes back only when \"{{criteria}}\" is met."
                }
            });
            if names.is_empty() {
                message
            } else {
                message.with("criteria", names.join("\", \""))
            }
        }
        StatusKeptFor::WorseStep { number, criteria } => {
            let message = match criteria {
                Some(name) => EvaluationSentence::new(
                    "The monitor keeps its status: it has the worst status of all its steps, and \
                     step {{step}} met \"{{criteria}}\" when it was last checked.",
                )
                .with("criteria", name),
                None => EvaluationSentence::new(
                    "The monitor keeps its status: it has the worst status of all its steps, and \
                     step {{step}} met no criteria that changes the status when it was last \
                     checked.",
                ),
            };
            message.with("step", number.to_string())
        }
    };
    let title = EvaluationSentence::new("Monitor status kept");
    MonitorEvaluationEvent::new(EventType::MonitorStatusKept, title, message, at)
}

/// The names of the first of some series, and how many more there are.
fn and_more(names: &str, more: usize) -> SentenceValue {
    if more == 0 {
        return names.into();
    }
    let and_more = "{{names}} and {{count}} more";
    let named = EvaluationSentence::counted(and_more, and_more, more as f64);
    named.with("names", names).into()
}

/// How many probes agree, and how many agree on the status when it is decided apart: they agree
/// on nothing else, or on a criteria that does not set it (`sets_status`).
pub(crate) fn probe_agreement(
    agreement: &ProbeAgreementResult,
    sets_status: bool,
    at: DateTime<Utc>,
) -> Vec<MonitorEvaluationEvent> {
    let on_status = &agreement.status_agreement;
    let is_status_alone = !agreement.has_agreement && on_status.has_agreement;
    let event = |message: &'static str, agreeing: usize| {
        let title = EvaluationSentence::new("Probe Agreement Check");
        let message = EvaluationSentence::new(message)
            .with("agreeing", agreeing.to_string())
            .with("required", agreement.required_count.to_string())
            .with("active", agreement.total_active_probes.to_string());
        MonitorEvaluationEvent::new(EventType::ProbeAgreement, title, message, at)
    };
    let on_all = if agreement.has_agreement {
        "Probe agreement reached: {{agreeing}}/{{required}} probes agree ({{active}} active probes \
         total)."
    } else if is_status_alone {
        "Probe agreement not reached: {{agreeing}}/{{required}} probes agree ({{active}} active \
         probes total). Nothing opens or resolves."
    } else {
        "Probe agreement not reached: {{agreeing}}/{{required}} probes agree ({{active}} active \
         probes total). Skipping status change."
    };
    let mut events = vec![event(on_all, agreement.agreement_count)];
    if is_status_alone || (agreement.has_agreement && !sets_status) {
        let on_status_alone = if on_status.has_agreement {
            "Probe agreement on the monitor's status reached: {{agreeing}}/{{required}} probes \
             agree ({{active}} active probes total)."
        } else {
            "Probe agreement on the monitor's status not reached: {{agreeing}}/{{required}} probes \
             agree ({{active}} active probes total). Keeping its status."
        };
        events.push(event(on_status_alone, on_status.agreement_count));
    }
    events
}

/// A criteria as an event names it: by the name that the project gave it.
fn criteria_name(name: Option<&str>) -> SentenceValue {
    match name.filter(|name| !name.is_empty()) {
        Some(name) => name.into(),
        None => SentenceValue::term("Unnamed criteria"),
    }
}

/// "parent monitor "Router" is Offline" (`buildSuppressionReasonSentence`).
fn parents_in_the_way(suppression: &DependencySuppression) -> EvaluationSentence {
    let parents: Vec<EvaluationSentence> = suppression
        .suppressing_parents
        .iter()
        .map(|parent| {
            EvaluationSentence::new("\"{{monitor}}\" is {{status}}")
                .with("monitor", parent.monitor_name.as_str())
                .with("status", parent.status_name.as_str())
        })
        .collect();
    let count = parents.len();
    let list: SentenceValue = if count > MAX_PARENTS_AS_VALUES {
        let parents: Vec<String> = parents.iter().map(EvaluationSentence::english).collect();
        parents.join(", ").into()
    } else {
        EvaluationSentence::list(parents).into()
    };
    EvaluationSentence::counted(
        "parent monitor {{parents}}",
        "parent monitors {{parents}}",
        count as f64,
    )
    .with("parents", list)
}

#[cfg(test)]
mod tests;
