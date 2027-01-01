//! Which records a criteria opens for the series that met it, and which open record already
//! speaks for a series.

use super::named_exceptions::names_exceptions;
use super::series_rollup::MAX_SERIES_RECORDS_PER_EVALUATION;
use super::store::OpenOneInput;
use super::*;
use crate::criteria::PerSeriesMatch;

/// A series that met a criteria, or the monitor as a whole.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SeriesToOpen<'a> {
    /// None for the monitor as a whole.
    pub(super) fingerprint: Option<&'a str>,
    pub(super) labels: Option<&'a Map<String, Value>>,
    /// What says which resources it is about.
    pub(super) identity: Option<&'a Map<String, Value>>,
    /// What else is known of the series: for the words of its records only.
    pub(super) context: Option<&'a Map<String, Value>>,
    /// Why the series met the criteria. Empty when that is the evaluation's own root cause.
    pub(super) root_cause: &'a str,
}

impl<'a> SeriesToOpen<'a> {
    pub(crate) fn new(
        fingerprint: Option<&'a str>,
        labels: Option<&'a Map<String, Value>>,
        context: Option<&'a Map<String, Value>>,
        root_cause: &'a str,
    ) -> Self {
        let labels = labels.filter(|labels| !labels.is_empty());
        Self {
            fingerprint: fingerprint_of_a_series(fingerprint),
            labels,
            identity: labels,
            context,
            root_cause,
        }
    }

    /// None for the monitor as a whole.
    pub(crate) fn fingerprint(&self) -> Option<&'a str> {
        self.fingerprint
    }

    /// Its name; none for the monitor as a whole.
    pub(crate) fn name(&self) -> Option<String> {
        let name = name_of_series(self.labels, self.context);
        (!name.is_empty()).then_some(name)
    }

    /// The series that met a criteria.
    pub(crate) fn of_match(one: &'a PerSeriesMatch) -> Self {
        let context = one.context.as_ref();
        let (fingerprint, labels) = (Some(one.fingerprint.as_str()), Some(&one.labels));
        Self {
            identity: Some(one.identity()).filter(|identity| !identity.is_empty()),
            ..Self::new(fingerprint, labels, context, &one.root_cause)
        }
    }
}

/// A fingerprint that names one series: not an empty one, nor the one of the whole monitor.
pub(super) fn fingerprint_of_a_series(fingerprint: Option<&str>) -> Option<&str> {
    fingerprint
        .map(str::trim)
        .filter(|fingerprint| !fingerprint.is_empty() && *fingerprint != WHOLE_MONITOR_FINGERPRINT)
}

/// A series that an open incident or alert speaks for.
#[derive(Debug, Clone)]
pub(crate) struct SeriesOfRecord {
    pub(crate) fingerprint: String,
    /// `None` for one of the many that a record stands for: it says no more of them.
    pub(crate) labels: Option<Map<String, Value>>,
    /// The criteria that opened the record, when it resolves by itself.
    pub(crate) criteria_id: Option<String>,
}

impl SeriesOfRecord {
    /// Those of a record: none for one of the monitor as a whole.
    pub(super) fn all_of(record: OpenRecord, resolves_by_itself: bool) -> Vec<Self> {
        let criteria_id = record.created_criteria_id.filter(|_| resolves_by_itself);
        if record.rolled_up_fingerprints.is_empty() {
            let own = fingerprint_of_a_series(record.series_fingerprint.as_deref());
            let own = own.map(|fingerprint| Self {
                fingerprint: fingerprint.to_string(),
                labels: record.series_labels,
                criteria_id,
            });
            return own.into_iter().collect();
        }
        let of_many = record.rolled_up_fingerprints.into_iter();
        of_many
            .map(|fingerprint| Self {
                fingerprint,
                labels: None,
                criteria_id: criteria_id.clone(),
            })
            .collect()
    }
}

/// Which of the series that meet a criteria at once get a record of their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OwnRecords {
    /// The first [`MAX_SERIES_RECORDS_PER_EVALUATION`] of them; one more stands for the rest.
    OfTheFirst,
    /// None of them: nothing the monitor watches sends data any more. A network or a gateway that
    /// takes a whole fleet with it is one outage, and so is the way of the data to this server.
    AllAreSilent,
}

/// What a record a criteria opens is about.
#[derive(Debug, Clone)]
pub(super) enum About<'a> {
    /// One series, or the monitor as a whole.
    One(SeriesToOpen<'a>),
    /// Every series past the ones that get a record of their own, in their order.
    Rest(Vec<SeriesToOpen<'a>>),
    /// Every series of a monitor that gets no data any more, in their order.
    AllSilent(Vec<SeriesToOpen<'a>>),
}

/// A record a criteria opens, from one of its templates.
#[derive(Debug, Clone)]
pub(crate) struct RecordToOpen<'a> {
    /// The id it is written with.
    id: Uuid,
    template: &'a Map<String, Value>,
    /// Which of the criteria's templates that is.
    place: usize,
    template_id: Option<String>,
    about: About<'a>,
}

/// What a criteria makes of the series that met it.
#[derive(Debug, Default)]
pub(crate) struct PlannedRecords<'a> {
    /// The records it opens, in the order they are opened.
    pub(crate) to_open: Vec<RecordToOpen<'a>>,
    /// The open records that kept one from being opened, each once, with the series it did so for.
    pub(crate) is_open: Vec<(&'a OpenRecord, SeriesToOpen<'a>)>,
    /// The series that a parent monitor speaks for.
    pub(crate) kept_by_parents: Vec<SeriesToOpen<'a>>,
}

/// What became of a record that a criteria was to open.
#[derive(Debug)]
pub(crate) enum Opened {
    Record(NamedRecord),
    /// Its template has no title for it.
    NoTitle,
    /// Its project has no severity to give it.
    NoSeverity,
    /// It waits to be written.
    Waits,
}

impl<'a> RecordToOpen<'a> {
    pub(super) fn id(&self) -> Uuid {
        self.id
    }

    /// How many series past the ones with a record of their own it stands for.
    pub(crate) fn stands_for_the_rest(&self) -> Option<usize> {
        match &self.about {
            About::Rest(rest) => Some(rest.len()),
            About::One(_) | About::AllSilent(_) => None,
        }
    }

    /// What opens it: the criteria, which of its templates, and for which series. The same each
    /// time that this part of the monitor opens a record.
    pub(crate) fn source(&self, kind: RecordKind, criteria: &Map<String, Value>) -> String {
        let place = self.place.to_string();
        let template = self.template_id.as_deref().unwrap_or(&place);
        let (about, series) = match &self.about {
            About::One(series) => ("one", series.fingerprint.unwrap_or_default()),
            About::Rest(_) => ("rest", ""),
            About::AllSilent(_) => ("all silent", ""),
        };
        let criteria = stored_id(criteria.get("id")).unwrap_or_default();
        json!([kind.noun(), criteria, template, about, series]).to_string()
    }

    /// The title it is opened with.
    pub(crate) fn title(&self, kind: RecordKind, opening: &Opening<'_>) -> String {
        let mut memory = TextMemory::default();
        let words = words_of_record(kind, opening, self.template, &self.about, &mut memory);
        words.map(|words| words.title).unwrap_or_default()
    }

    /// The series it is about; none for a record of the whole monitor or of many series.
    fn series(&self) -> Option<&SeriesToOpen<'a>> {
        match &self.about {
            About::One(series) if series.fingerprint.is_some() => Some(series),
            About::One(_) | About::Rest(_) | About::AllSilent(_) => None,
        }
    }

    /// The fingerprint of the series it is about.
    pub(crate) fn series_fingerprint(&self) -> Option<&'a str> {
        self.series()?.fingerprint
    }

    /// What says which resources the series it is about is linked to.
    pub(crate) fn series_identity(&self) -> Option<&'a Map<String, Value>> {
        self.series()?.identity
    }

    /// Whether one of its texts places the exceptions of an Exceptions monitor.
    pub(super) fn names_exceptions(&self) -> bool {
        ["title", "description", "remediationNotes"]
            .iter()
            .filter_map(|text| self.template.get(*text)?.as_str())
            .any(names_exceptions)
    }
}

/// The open records of one criteria by the series they speak for: a series is looked up, not
/// searched for in every open record.
struct OpenRecordsBySeries<'a>(HashMap<Option<&'a str>, Vec<&'a OpenRecord>>);

impl<'a> OpenRecordsBySeries<'a> {
    fn of_criteria(open: impl Iterator<Item = &'a OpenRecord>, criteria_id: Option<&str>) -> Self {
        let mut by_series: HashMap<Option<&str>, Vec<&OpenRecord>> = HashMap::new();
        for record in open {
            if record.created_criteria_id.as_deref() != criteria_id {
                continue;
            }
            let own = fingerprint_of_a_series(record.series_fingerprint.as_deref());
            let rolled_up = record.rolled_up_fingerprints.iter();
            for series in std::iter::once(own).chain(rolled_up.map(|one| Some(one.as_str()))) {
                by_series.entry(series).or_default().push(record);
            }
        }
        Self(by_series)
    }

    /// The record that `template_id` of the criteria would open for the series, when it is open
    /// already. An incident raised before its template had an id stands for every template of its
    /// criteria, and so does every alert.
    fn find(
        &self,
        kind: RecordKind,
        series: Option<&str>,
        template_id: Option<&str>,
    ) -> Option<&'a OpenRecord> {
        let records = self.0.get(&series).map_or(&[][..], Vec::as_slice);
        let mut records = records.iter().copied();
        records.find(|record| match kind {
            RecordKind::Alert => true,
            RecordKind::Incident => {
                let created = record.created_template_id.as_deref();
                created.is_none() || created == template_id
            }
        })
    }
}

/// What a report that some series recovered makes of an open record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum AfterRecoveries {
    /// It is about none of them.
    Unchanged,
    /// It stood for many series and still stands for these.
    StandsFor(Vec<String>),
    /// No series it speaks for is left.
    Recovered,
}

/// Where series resolve only when something says so - a request, a log - and `is_recovered` says
/// which did (`MonitorSeriesRollup.seriesLeftAfterRecoveries`): a record that stands for many
/// recovers with the last of them.
pub(super) fn after_recoveries(
    record: &OpenRecord,
    is_recovered: impl Fn(&str) -> bool,
) -> AfterRecoveries {
    let stood_for = &record.rolled_up_fingerprints;
    if stood_for.is_empty() {
        let own = record.series_fingerprint.as_deref();
        return if own.is_some_and(is_recovered) {
            AfterRecoveries::Recovered
        } else {
            AfterRecoveries::Unchanged
        };
    }
    let left: Vec<String> = stood_for
        .iter()
        .filter(|series| !is_recovered(series))
        .cloned()
        .collect();
    if left.is_empty() {
        AfterRecoveries::Recovered
    } else if left.len() < stood_for.len() {
        AfterRecoveries::StandsFor(left)
    } else {
        AfterRecoveries::Unchanged
    }
}

/// The records of `kind` the templates of a criteria open for `series`, in the order they are
/// opened: from each template one for each series that has none open - `open` are the records
/// still open - and one more that stands for all that get none of their own ([`OwnRecords`]).
fn plan_records<'a>(
    kind: RecordKind,
    criteria: &'a Map<String, Value>,
    open: impl Iterator<Item = &'a OpenRecord>,
    series: &[SeriesToOpen<'a>],
    own_records: OwnRecords,
) -> PlannedRecords<'a> {
    let limit = match own_records {
        OwnRecords::OfTheFirst => MAX_SERIES_RECORDS_PER_EVALUATION,
        OwnRecords::AllAreSilent => 0,
    };
    let criteria_id = stored_id(criteria.get("id"));
    let open = OpenRecordsBySeries::of_criteria(open, criteria_id.as_deref());
    let mut planned = PlannedRecords::default();
    let mut found_open = HashSet::new();
    for (place, template) in items(criteria.get(kind.templates_key())).iter().enumerate() {
        let Some(template) = template.as_object() else {
            tracing::error!(
                criteria_id,
                "One of the {} of a criteria is not a template: nothing is opened from it.",
                kind.templates_key()
            );
            continue;
        };
        let template_id = template
            .get("id")
            .and_then(id_text)
            .filter(|id| !id.is_empty());
        let record = |about: About<'a>| RecordToOpen {
            id: Uuid::new_v4(),
            template,
            place,
            template_id: template_id.clone(),
            about,
        };
        let mut of_series = 0;
        let mut rest = Vec::new();
        for one in series {
            if let Some(record) = open.find(kind, one.fingerprint, template_id.as_deref()) {
                if found_open.insert(record.named.id) {
                    planned.is_open.push((record, *one));
                }
                continue;
            }
            if one.fingerprint.is_some() {
                if of_series == limit {
                    rest.push(*one);
                    continue;
                }
                of_series += 1;
            }
            planned.to_open.push(record(About::One(*one)));
        }
        let of_the_rest = match (own_records, rest.as_slice()) {
            (_, []) => None,
            (OwnRecords::OfTheFirst, _) => Some(About::Rest(rest)),
            (OwnRecords::AllAreSilent, [only]) => Some(About::One(*only)),
            (OwnRecords::AllAreSilent, _) => Some(About::AllSilent(rest)),
        };
        planned.to_open.extend(of_the_rest.map(record));
    }
    planned
}

impl MonitorRecords {
    /// What the criteria makes of `series`, all of which met it ([`plan_records`]): nothing for
    /// those that a parent monitor speaks for. None when it opens none of the kind or a switch
    /// turns them off. For a message that is judged again the records to open are the ones of the
    /// first time: what it opened then is among them ([`Self::take_out_opened`]), and stands for
    /// nothing else.
    pub(crate) fn records_to_open<'a>(
        &self,
        kind: RecordKind,
        criteria: &'a Map<String, Value>,
        open: &'a [OpenRecord],
        suppression: &DependencySuppression,
        series: &[SeriesToOpen<'a>],
        own_records: OwnRecords,
    ) -> PlannedRecords<'a> {
        if !truthy(criteria.get(kind.creates_key())) || self.is_disabled(kind) {
            return PlannedRecords::default();
        }
        let (kept_by_parents, series): (Vec<SeriesToOpen<'a>>, Vec<_>) = series
            .iter()
            .copied()
            .partition(|one| suppression.speaks_for(one.labels));
        if !kept_by_parents.is_empty() {
            let (noun, reason) = (kind.noun(), suppression.reason());
            tracing::debug!("Skipping {noun} creation: {reason}.");
        }
        let message = self.message.as_ref();
        let of_others = open
            .iter()
            .filter(|record| !message.is_some_and(|message| message.made(record.named.id)));
        let mut planned = PlannedRecords {
            kept_by_parents,
            ..plan_records(kind, criteria, of_others, &series, own_records)
        };
        let Some(message) = message else {
            return planned;
        };
        let mut given = HashSet::new();
        for record in &mut planned.to_open {
            let source = record.source(kind, criteria);
            record.id = message.id_of(&[&source]);
            // Of two templates with one id, each opens its own.
            if !given.insert(record.id) {
                record.id = message.id_of(&[&source, &record.place.to_string()]);
            }
        }
        planned
    }

    /// Opens a record [`Self::records_to_open`] listed; `summary` is what the evaluation has done
    /// so far, for the check that the record keeps.
    pub(crate) async fn open_planned_record(
        &self,
        kind: RecordKind,
        opening: &Opening<'_>,
        record: &RecordToOpen<'_>,
        evidence: Option<&RecordEvidence<'_>>,
        summary: Option<&MonitorEvaluationSummary>,
    ) -> Result<Opened, RecordsError> {
        let criteria_id = stored_id(opening.criteria.get("id"));
        let input = OpenOneInput {
            kind,
            opening,
            template: record.template,
            criteria_id: criteria_id.as_deref(),
            template_id: record.template_id.as_deref(),
            about: &record.about,
            id: record.id,
            source: record.source(kind, opening.criteria),
            evidence,
            summary,
        };
        self.open_one(input).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A criteria that opens an incident and an alert from each of the templates.
    fn criteria(templates: &[&str]) -> Map<String, Value> {
        let templates: Vec<Value> = templates
            .iter()
            .map(|id| json!({ "id": id, "title": id }))
            .collect();
        Map::from_iter([
            ("id".to_string(), json!("hot")),
            ("incidents".to_string(), json!(templates)),
            ("alerts".to_string(), json!(templates)),
        ])
    }

    /// An open record of `template` of the criteria about `series`, or about the whole monitor.
    fn open_record(template: Option<&str>, series: Option<&str>) -> OpenRecord {
        OpenRecord {
            named: NamedRecord {
                id: Uuid::new_v4(),
                ..NamedRecord::default()
            },
            created_criteria_id: Some("hot".to_string()),
            created_template_id: template.map(str::to_string),
            series_fingerprint: series.map(str::to_string),
            series_labels: None,
            rolled_up_fingerprints: Vec::new(),
        }
    }

    /// An open record of `template` that stands for many series.
    fn open_rollup(template: Option<&str>, series: &[&str]) -> OpenRecord {
        OpenRecord {
            rolled_up_fingerprints: series.iter().map(ToString::to_string).collect(),
            ..open_record(template, Some("series-rollup:1"))
        }
    }

    /// The incidents of a criteria while something the monitor watches sends data.
    fn plan<'a>(
        criteria: &'a Map<String, Value>,
        open: &'a [OpenRecord],
        series: &[SeriesToOpen<'a>],
    ) -> Vec<RecordToOpen<'a>> {
        let (kind, own_records) = (RecordKind::Incident, OwnRecords::OfTheFirst);
        plan_records(kind, criteria, open.iter(), series, own_records).to_open
    }

    /// What opens for the series `fp-<number>` while others send data.
    fn opened(kind: RecordKind, templates: &[&str], open: &[OpenRecord], series: usize) -> String {
        opened_with(OwnRecords::OfTheFirst, kind, templates, open, series)
    }

    /// What opens for the series `fp-<number>`: how many records of their own from the first to
    /// the last, then what the record for the rest stands for, for each template.
    fn opened_with(
        own_records: OwnRecords,
        kind: RecordKind,
        templates: &[&str],
        open: &[OpenRecord],
        series: usize,
    ) -> String {
        let fingerprints: Vec<String> = (0..series).map(|number| format!("fp-{number}")).collect();
        let series: Vec<SeriesToOpen<'_>> = fingerprints
            .iter()
            .map(|one| SeriesToOpen::new(Some(one), None, None, ""))
            .collect();
        let criteria = criteria(templates);
        let mut words: Vec<String> = Vec::new();
        let mut own: Vec<&str> = Vec::new();
        for record in plan_records(kind, &criteria, open.iter(), &series, own_records).to_open {
            let id = record.template_id.clone().unwrap_or_default();
            match &record.about {
                About::One(one) => {
                    own.push(one.fingerprint.unwrap_or("the monitor"));
                    let first = own.first().copied().unwrap_or_default();
                    let last = own.last().copied().unwrap_or_default();
                    if own.len() > 1 {
                        words.pop();
                    }
                    words.push(format!("{id}: {} from {first} to {last}", own.len()));
                }
                About::Rest(rest) | About::AllSilent(rest) => {
                    let name = |one: Option<&SeriesToOpen<'_>>| {
                        one.and_then(|one| one.fingerprint)
                            .unwrap_or_default()
                            .to_string()
                    };
                    words.push(format!(
                        "{id}: 1 for {} from {} to {}",
                        rest.len(),
                        name(rest.first()),
                        name(rest.last())
                    ));
                    own.clear();
                }
            }
        }
        words.join(", ")
    }

    #[test]
    fn the_series_past_fifty_share_one_record() {
        for kind in [RecordKind::Incident, RecordKind::Alert] {
            for (series, expected) in [
                (0, ""),
                (1, "page: 1 from fp-0 to fp-0"),
                (50, "page: 50 from fp-0 to fp-49"),
                (
                    51,
                    "page: 50 from fp-0 to fp-49, page: 1 for 1 from fp-50 to fp-50",
                ),
                (
                    5_000,
                    "page: 50 from fp-0 to fp-49, page: 1 for 4950 from fp-50 to fp-4999",
                ),
            ] {
                assert_eq!(opened(kind, &["page"], &[], series), expected);
            }
        }
    }

    #[test]
    fn a_fleet_that_is_silent_as_a_whole_has_one_record() {
        let silent_before = [open_record(Some("page"), Some("fp-0"))];
        for (open, series, expected) in [
            (&[][..], 0, ""),
            // The only host of a project is called by its name.
            (&[], 1, "page: 1 from fp-0 to fp-0"),
            (&[], 2, "page: 1 for 2 from fp-0 to fp-1"),
            (&[], 5_000, "page: 1 for 5000 from fp-0 to fp-4999"),
            (&silent_before, 2, "page: 1 from fp-1 to fp-1"),
            (&silent_before, 60, "page: 1 for 59 from fp-1 to fp-59"),
        ] {
            for kind in [RecordKind::Incident, RecordKind::Alert] {
                let all_silent = OwnRecords::AllAreSilent;
                let opened = opened_with(all_silent, kind, &["page"], open, series);
                assert_eq!(opened, expected);
            }
        }
    }

    /// The first template has an incident open for thirty of the hundred series: they are not
    /// counted, and what the second one opens does not depend on them.
    #[test]
    fn each_template_counts_the_series_it_opens_a_record_for() {
        let open: Vec<OpenRecord> = (0..30)
            .map(|number| open_record(Some("page"), Some(&format!("fp-{number}"))))
            .collect();
        assert_eq!(
            opened(RecordKind::Incident, &["page"], &open, 100),
            "page: 50 from fp-30 to fp-79, page: 1 for 20 from fp-80 to fp-99"
        );
        assert_eq!(
            opened(RecordKind::Incident, &["ticket"], &open, 100),
            "ticket: 50 from fp-0 to fp-49, ticket: 1 for 50 from fp-50 to fp-99"
        );
        let both = opened(RecordKind::Incident, &["page", "ticket"], &open, 100);
        assert_eq!(
            both,
            "page: 50 from fp-30 to fp-79, page: 1 for 20 from fp-80 to fp-99, \
             ticket: 50 from fp-0 to fp-49, ticket: 1 for 50 from fp-50 to fp-99"
        );
        // An open alert stands for every template of its criteria.
        assert_eq!(
            opened(RecordKind::Alert, &["ticket"], &open, 100),
            "ticket: 50 from fp-30 to fp-79, ticket: 1 for 20 from fp-80 to fp-99"
        );
    }

    #[test]
    fn a_series_an_open_record_stands_for_opens_no_other() {
        let mut open: Vec<OpenRecord> = (0..50)
            .map(|number| open_record(Some("page"), Some(&format!("fp-{number}"))))
            .collect();
        open.push(open_rollup(Some("page"), &["fp-50", "fp-51"]));
        for (kind, templates, series, expected) in [
            // Nothing new breaches.
            (RecordKind::Incident, ["page"], 52, ""),
            (RecordKind::Alert, ["page"], 52, ""),
            // One that breaches later opens its own.
            (
                RecordKind::Incident,
                ["page"],
                53,
                "page: 1 from fp-52 to fp-52",
            ),
            (
                RecordKind::Alert,
                ["page"],
                53,
                "page: 1 from fp-52 to fp-52",
            ),
            // The incidents are another template's.
            (
                RecordKind::Incident,
                ["ticket"],
                52,
                "ticket: 50 from fp-0 to fp-49, ticket: 1 for 2 from fp-50 to fp-51",
            ),
            (RecordKind::Alert, ["ticket"], 52, ""),
        ] {
            assert_eq!(opened(kind, &templates, &open, series), expected);
        }
        // A record of no template stands for all of them, one of another criteria for none.
        let untold = [open_rollup(None, &["fp-0"])];
        assert_eq!(opened(RecordKind::Incident, &["page"], &untold, 1), "");
        let mut elsewhere = open_rollup(Some("page"), &["fp-0"]);
        elsewhere.created_criteria_id = Some("cold".to_string());
        assert_eq!(
            opened(RecordKind::Incident, &["page"], &[elsewhere], 1),
            "page: 1 from fp-0 to fp-0"
        );
    }

    /// Neither held back for the series before it nor taken for one of them.
    #[test]
    fn the_monitor_as_a_whole_is_no_series() {
        let labels = Map::new();
        for fingerprint in [None, Some(""), Some("  "), Some(WHOLE_MONITOR_FINGERPRINT)] {
            let one = SeriesToOpen::new(fingerprint, Some(&labels), None, "");
            assert_eq!(one.fingerprint, None);
            assert!(one.labels.is_none());
        }
        let fingerprints: Vec<String> = (0..51).map(|number| format!("fp-{number}")).collect();
        let mut series: Vec<SeriesToOpen<'_>> = fingerprints
            .iter()
            .map(|one| SeriesToOpen::new(Some(one), None, None, ""))
            .collect();
        series.push(SeriesToOpen::new(None, None, None, ""));
        let criteria = criteria(&["page"]);
        let records = plan(&criteria, &[], &series);
        assert_eq!(records.len(), 52);
        let of_the_monitor = records
            .iter()
            .filter(|record| matches!(&record.about, About::One(one) if one.fingerprint.is_none()));
        assert_eq!(of_the_monitor.count(), 1);
        // It is open once, whichever way its record was written.
        for own in [None, Some(WHOLE_MONITOR_FINGERPRINT)] {
            let open = [open_record(Some("page"), own)];
            let whole = [SeriesToOpen::new(None, None, None, "")];
            assert!(plan(&criteria, &open, &whole).is_empty());
        }
    }

    #[test]
    fn a_template_that_is_none_opens_nothing_and_keeps_none_from_opening() {
        let mut criteria = criteria(&["page"]);
        criteria.insert(
            "incidents".to_string(),
            json!(["not a template", { "title": "Down" }]),
        );
        let whole = [SeriesToOpen::new(None, None, None, "")];
        let records = plan(&criteria, &[], &whole);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].template_id, None);
        criteria.remove("incidents");
        assert!(plan(&criteria, &[], &whole).is_empty());
    }

    /// `MonitorSeriesRollup.seriesLeftAfterRecoveries`.
    #[test]
    fn a_record_of_many_series_recovers_with_the_last_of_them() {
        let record = open_rollup(None, &["fp-1", "fp-2", "fp-3"]);
        for (recovered, expected) in [
            (&["fp-9"][..], AfterRecoveries::Unchanged),
            // Its own fingerprint is no series'.
            (&["series-rollup:1"], AfterRecoveries::Unchanged),
            (
                &["fp-2"],
                AfterRecoveries::StandsFor(vec!["fp-1".to_string(), "fp-3".to_string()]),
            ),
            (&["fp-3", "fp-1", "fp-2"], AfterRecoveries::Recovered),
        ] {
            let after = after_recoveries(&record, |series| recovered.contains(&series));
            assert_eq!(after, expected, "{recovered:?}");
        }
        for (own, expected) in [
            (Some("fp-1"), AfterRecoveries::Recovered),
            (Some("fp-2"), AfterRecoveries::Unchanged),
            (None, AfterRecoveries::Unchanged),
        ] {
            let after = after_recoveries(&open_record(None, own), |series| series == "fp-1");
            assert_eq!(after, expected, "{own:?}");
        }
    }
}
