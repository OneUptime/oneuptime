//! A page about a record that is not new: a policy waited with it, its severity changed, it was
//! reopened, or nobody took it on the level before. Its words do not call it new. They say what is
//! new about it, if something is, and since when it is open.

use super::call::as_sentence;
use super::PageWords;
use crate::escalation::{PassOnReader, PassOnWords};
use crate::node_dates::date_for_reader;
use chrono::{DateTime, Utc};
use ou_i18n::ServerTranslator;

const OPEN_SINCE: &str = "Open since {{time}}";

/// What is new about a record, for which somebody is paged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum News {
    /// It was created a moment ago.
    Created,
    /// Its severity changed.
    Severity,
    /// It was reopened after it was resolved.
    Reopened,
}

/// Since when a record is open, and what whoever is paged about it reads times by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OpenSince {
    /// When it was declared, or reopened last.
    pub(crate) at: DateTime<Utc>,
    pub(crate) news: Option<News>,
    /// Their time zone and their clock, where they chose them.
    pub(crate) timezone: Option<String>,
    pub(crate) clock_format: Option<String>,
    /// When they are paged: a call tells a time of another day with its day.
    pub(crate) paged_at: DateTime<Utc>,
}

impl OpenSince {
    /// Whether whoever is paged about the record is told that it is a new one.
    pub(super) fn is_new(&self) -> bool {
        self.news == Some(News::Created)
    }

    /// "Dec 27, 2026, 2:05 PM UTC", as the person reads a time in `language`.
    pub(super) fn time(&self, language: &str) -> String {
        date_for_reader(
            self.at,
            self.timezone.as_deref(),
            self.clock_format.as_deref(),
            language,
        )
    }
}

impl PageWords<'_> {
    /// Since when its record is open, where that is told because it is not new. A page that comes
    /// again says how long ago the record was acknowledged.
    fn open(&self) -> Option<&OpenSince> {
        self.open_since
            .filter(|open| self.again.is_none() && !open.is_new())
    }

    /// Whether it pages somebody on call about a record that is not new. Where somebody asked for
    /// the page, or it goes to an observer, it says that first.
    pub(super) fn is_of_open_record(&self) -> bool {
        self.open().is_some() && !self.is_observer && self.asked_for.is_none()
    }

    /// What is new about a record that is not: "Incident INC-42 was reopened".
    pub(super) fn news(&self, translator: ServerTranslator) -> Option<String> {
        let news = self.open().filter(|_| self.is_of_open_record())?.news?;
        let (number, severity) = (self.number.trim(), self.severity.trim());
        let sentence = match news {
            _ if number.is_empty() => return None,
            News::Created => return None,
            News::Severity if severity.is_empty() => return None,
            News::Severity => "{Kind} {{number}} now has severity {{severity}}",
            News::Reopened => "{Kind} {{number}} was reopened",
        };
        Some(translator.translate_template(
            &super::about(self.kind, sentence),
            &[("number", number), ("severity", severity)],
        ))
    }

    /// Whether what is new about its record says how bad it is already.
    pub(super) fn has_severity_in_news(&self) -> bool {
        self.open().and_then(|open| open.news) == Some(News::Severity)
    }

    /// "Open since Dec 27, 2026, 2:05 PM UTC".
    pub(super) fn open_since_line(&self) -> Option<String> {
        let time = self.open()?.time(self.translator.language());
        Some(self.say(OPEN_SINCE, &[("time", &time)]))
    }

    /// The same as a call says it: "Open since 2:05 PM UTC", and with the day for another day than
    /// the one they are called on.
    pub(super) fn open_since_spoken(&self) -> Option<String> {
        let open = self.open()?;
        let reader = PassOnReader {
            timezone: open.timezone.as_deref(),
            clock_format: open.clock_format.as_deref(),
            now: open.paged_at,
        };
        let time = PassOnWords::spoken(self.translator, reader).time(open.at);
        Some(self.say(OPEN_SINCE, &[("time", &time)]))
    }

    /// The first line of its email, where nobody asked for it: "Incident INC-42 was reopened. Open
    /// since Dec 27, 2026, 2:05 PM UTC."
    pub(super) fn open_line(&self) -> Option<String> {
        let since = self
            .open_since_line()
            .filter(|_| self.asked_for.is_none())?;
        let t = self.translator;
        let what = self.news(t).unwrap_or_else(|| {
            let (record, project) = (self.record(), self.project.trim());
            let sentence = if project.is_empty() {
                "{{record}} is still not resolved"
            } else {
                "{{record}} in {{project}} is still not resolved"
            };
            t.translate_template(sentence, &[("record", &record), ("project", project)])
        });
        Some(self.in_one_line(&what, &since))
    }

    /// Two sentences beside each other, each with its mark at the end.
    pub(super) fn in_one_line(&self, first: &str, second: &str) -> String {
        let language = self.translator.language();
        self.translator.translate_template(
            "{{first}} {{second}}",
            &[
                ("first", &as_sentence(first, language)),
                ("second", &as_sentence(second, language)),
            ],
        )
    }
}
