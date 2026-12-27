//! What the law may ask after an exposure (the "what the law may ask" section of Node's
//! `Types/DataSecurity/ExposureAssessment.ts` at `9d77202ce4e`): the table of
//! [`super::breach_laws`] applied to the exposure's facts - each notice with why it may apply or
//! does not, what a person must still check, and its deadline counted from when the exposure was
//! found - and what the table does not cover, so silence is never read as "no obligation". It is
//! not legal advice. Pure; times are milliseconds since the epoch.

use super::breach_laws::{
    breach_place_of_country, uncovered_us_states, BreachCondition, BreachDataElement,
    BreachDeadlineStart, BreachDeadlineUnit, BreachLawId, BreachLawRule, BreachPeopleThreshold,
    BreachPlace,
};
use super::reads::{Reads, ReadsLogged};
use super::whose::WhoseData;
use super::window::{time_of_text, to_iso};
use chrono::{Datelike, TimeZone, Utc, Weekday};
use serde_json::{json, Map, Value};
use std::cmp::Ordering;
use std::collections::HashMap;

/// One hour, in milliseconds.
const HOUR_IN_MS: i64 = 60 * 60 * 1000;
/// One day, in milliseconds.
const DAY_IN_MS: i64 = 24 * HOUR_IN_MS;

/// Whether a notice may apply (`BreachObligationStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObligationStatus {
    /// The facts meet what plain code can check; a person checks the rest.
    MayApply,
    /// A fact rules it out.
    NotTriggered,
    /// It takes effect later.
    NotYetInForce,
}

impl ObligationStatus {
    /// As Node writes it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MayApply => "MayApply",
            Self::NotTriggered => "NotTriggered",
            Self::NotYetInForce => "NotYetInForce",
        }
    }

    /// `STATUS_ORDER`: what may apply first, then what is not in force yet, then what the facts
    /// rule out.
    const fn order(self) -> u8 {
        match self {
            Self::MayApply => 0,
            Self::NotYetInForce => 1,
            Self::NotTriggered => 2,
        }
    }
}

/// Why a notice may apply, or does not (`BreachReasonKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasonKind {
    /// Some of the people live where it applies.
    PeopleIn,
    /// A person said the people live only elsewhere.
    PeopleNamedElsewhere,
    /// The store holds what it covers.
    Holds,
    /// The store holds none of it.
    HoldsNoneOf,
    /// The store holds no personal data.
    NoPersonalData,
    /// About how many records the store holds.
    Records,
    /// Its reads are not logged.
    ReadsNotLogged,
    /// Whether they are is not known.
    ReadsUnknown,
    /// The store's access logs show reads from outside the company.
    ReadFromOutsideLogged,
    /// Not in force yet, on the day it was found or now.
    NotInForce,
    /// In force now, but it took effect after the exposure was found.
    InForceAfterFound,
    /// A newer text replaced it before the exposure was found.
    ReplacedBeforeFound,
}

impl ReasonKind {
    /// As Node writes it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PeopleIn => "PeopleIn",
            Self::PeopleNamedElsewhere => "PeopleNamedElsewhere",
            Self::Holds => "Holds",
            Self::HoldsNoneOf => "HoldsNoneOf",
            Self::NoPersonalData => "NoPersonalData",
            Self::Records => "Records",
            Self::ReadsNotLogged => "ReadsNotLogged",
            Self::ReadsUnknown => "ReadsUnknown",
            Self::ReadFromOutsideLogged => "ReadFromOutsideLogged",
            Self::NotInForce => "NotInForce",
            Self::InForceAfterFound => "InForceAfterFound",
            Self::ReplacedBeforeFound => "ReplacedBeforeFound",
        }
    }
}

/// Why a notice may apply, or does not, with the facts it names (`BreachReason`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reason {
    /// What kind of reason.
    pub kind: ReasonKind,
    /// The places it names.
    pub places: Option<Vec<BreachPlace>>,
    /// The elements it names.
    pub elements: Option<Vec<BreachDataElement>>,
    /// The records, or reads, it counts.
    pub records: Option<i64>,
    /// Its day, YYYY-MM-DD.
    pub date: Option<String>,
}

impl Reason {
    fn of(kind: ReasonKind) -> Self {
        Self {
            kind,
            places: None,
            elements: None,
            records: None,
            date: None,
        }
    }

    /// As the server answers it.
    pub fn to_json(&self) -> Value {
        let mut out = Map::from_iter([("kind".to_string(), json!(self.kind.as_str()))]);
        if let Some(places) = &self.places {
            out.insert(
                "places".to_string(),
                json!(places
                    .iter()
                    .map(|place| place.as_str())
                    .collect::<Vec<_>>()),
            );
        }
        if let Some(elements) = &self.elements {
            out.insert(
                "elements".to_string(),
                json!(elements
                    .iter()
                    .map(|element| element.as_str())
                    .collect::<Vec<_>>()),
            );
        }
        if let Some(records) = self.records {
            out.insert("records".to_string(), json!(records));
        }
        if let Some(date) = &self.date {
            out.insert("date".to_string(), json!(date));
        }
        Value::Object(out)
    }
}

/// What a person still checks (`BreachCheckKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckKind {
    /// A condition of the law.
    Condition,
    /// Whether the people live where it applies.
    PeopleLiveIn,
    /// How many people.
    PeopleCount,
    /// Fewer than how many.
    FewerPeopleThan,
    /// Whether the numbers were held with names.
    HeldWithNames,
    /// Whether anyone outside read it.
    ReadFromOutside,
}

impl CheckKind {
    /// As Node writes it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Condition => "Condition",
            Self::PeopleLiveIn => "PeopleLiveIn",
            Self::PeopleCount => "PeopleCount",
            Self::FewerPeopleThan => "FewerPeopleThan",
            Self::HeldWithNames => "HeldWithNames",
            Self::ReadFromOutside => "ReadFromOutside",
        }
    }
}

/// What a person still checks: a condition of the law, or a fact plain code cannot know
/// (`BreachCheck`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    /// What kind of check.
    pub kind: CheckKind,
    /// The condition.
    pub condition: Option<BreachCondition>,
    /// The places.
    pub places: Option<Vec<BreachPlace>>,
    /// How many people it takes.
    pub threshold: Option<BreachPeopleThreshold>,
    /// Fewer than how many.
    pub count: Option<u32>,
}

impl Check {
    fn of(kind: CheckKind) -> Self {
        Self {
            kind,
            condition: None,
            places: None,
            threshold: None,
            count: None,
        }
    }

    /// As the server answers it.
    pub fn to_json(&self) -> Value {
        let mut out = Map::from_iter([("kind".to_string(), json!(self.kind.as_str()))]);
        if let Some(condition) = self.condition {
            out.insert("condition".to_string(), json!(condition.as_str()));
        }
        if let Some(places) = &self.places {
            out.insert(
                "places".to_string(),
                json!(places
                    .iter()
                    .map(|place| place.as_str())
                    .collect::<Vec<_>>()),
            );
        }
        if let Some(threshold) = self.threshold {
            out.insert(
                "threshold".to_string(),
                json!({ "count": threshold.count, "isMoreThan": threshold.is_more_than }),
            );
        }
        if let Some(count) = self.count {
            out.insert("count".to_string(), json!(count));
        }
        Value::Object(out)
    }
}

/// One row of the table, applied to the facts (`BreachObligation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Obligation {
    /// The row.
    pub rule_id: BreachLawId,
    /// Whether it may apply.
    pub status: ObligationStatus,
    /// Why, or why not.
    pub reasons: Vec<Reason>,
    /// What a person still checks.
    pub checks: Vec<Check>,
    /// Whether the facts place some of the people where it applies, or it applies wherever they
    /// live.
    pub is_place_known: bool,
    /// When the exposure was found, which its deadline counts from, as an ISO text.
    pub found_at: String,
    /// Its deadline, when it has a length of time.
    pub due_at: Option<String>,
    /// A deadline counted from another notice: the latest it can be, if that notice is given on
    /// its last day.
    pub is_due_at_the_latest: Option<bool>,
}

impl Obligation {
    /// As the server answers it.
    pub fn to_json(&self) -> Value {
        let mut out = Map::from_iter([
            ("ruleId".to_string(), json!(self.rule_id.as_str())),
            ("status".to_string(), json!(self.status.as_str())),
            (
                "reasons".to_string(),
                Value::Array(self.reasons.iter().map(Reason::to_json).collect()),
            ),
            (
                "checks".to_string(),
                Value::Array(self.checks.iter().map(Check::to_json).collect()),
            ),
            ("isPlaceKnown".to_string(), json!(self.is_place_known)),
            ("foundAt".to_string(), json!(self.found_at)),
        ]);
        if let Some(due_at) = &self.due_at {
            out.insert("dueAt".to_string(), json!(due_at));
        }
        if let Some(latest) = self.is_due_at_the_latest {
            out.insert("isDueAtTheLatest".to_string(), json!(latest));
        }
        Value::Object(out)
    }
}

/// `addBusinessDays`: Monday to Friday, in UTC - public holidays are not taken off.
pub fn add_business_days(from: i64, days: i64) -> i64 {
    let mut at = from;
    let mut left = days.max(0);
    while left > 0 {
        at += DAY_IN_MS;
        let weekday = Utc
            .timestamp_millis_opt(at)
            .single()
            .map(|day| day.weekday());
        if !matches!(weekday, Some(Weekday::Sat | Weekday::Sun)) {
            left -= 1;
        }
    }
    at
}

/// `getBreachDueAt`: a deadline's moment, counted from when the exposure was found - hours as
/// hours, calendar days as days of twenty-four hours, business days as weekdays, and "60 days
/// after the end of the calendar year" as the 60th day of the next year. None for no length of
/// time.
pub fn breach_due_at(
    rule: &BreachLawRule,
    found_at: i64,
    due_at_of: &HashMap<BreachLawId, i64>,
) -> Option<i64> {
    let deadline = rule.deadline;
    let amount = i64::from(deadline.amount?);
    if deadline.unit.is_without_length() {
        return None;
    }
    let mut from = found_at;
    if deadline.start == BreachDeadlineStart::PeopleNotified {
        from = *deadline
            .after_rule
            .and_then(|after| due_at_of.get(&after))?;
    }
    if deadline.start == BreachDeadlineStart::EndOfCalendarYear {
        // The end of the year it was found in, in UTC: midnight that starts the next.
        let year = Utc.timestamp_millis_opt(found_at).single()?.year();
        let next = Utc.with_ymd_and_hms(year + 1, 1, 1, 0, 0, 0).single()?;
        return Some(next.timestamp_millis() + amount * DAY_IN_MS - 60 * 1000);
    }
    match deadline.unit {
        BreachDeadlineUnit::Hours => Some(from + amount * HOUR_IN_MS),
        BreachDeadlineUnit::CalendarDays => Some(from + amount * DAY_IN_MS),
        BreachDeadlineUnit::BusinessDays => Some(add_business_days(from, amount)),
        _ => None,
    }
}

/// `toDayStart`: a row's day (YYYY-MM-DD) as its first moment, in UTC; none for none.
fn day_start(day: Option<&str>) -> Option<i64> {
    time_of_text(Some(&format!("{}T00:00:00.000Z", day?)))
}

/// `isBreachLawInForce`: whether a row is in force on a day - from its `inForceFrom`, and until a
/// newer text replaces it on its `inForceUntil`, in UTC.
pub fn is_in_force(rule: &BreachLawRule, on: i64) -> bool {
    day_start(rule.in_force_from).is_none_or(|from| on >= from)
        && day_start(rule.in_force_until).is_none_or(|until| on < until)
}

/// `isBreachLawReplacedOn`: whether a newer text had replaced a row by a day - from then on the
/// newer text's row applies.
pub fn is_replaced_on(rule: &BreachLawRule, on: i64) -> bool {
    day_start(rule.in_force_until).is_some_and(|until| on >= until)
}

/// What the table is applied to (`BreachLawFacts`).
#[derive(Debug, Clone, Copy)]
pub struct LawFacts<'a> {
    /// Whose data it was.
    pub whose: &'a WhoseData,
    /// Who could read it, and whether anyone did.
    pub reads: &'a Reads,
    /// When the exposure was found: its deadlines count from it, and it picks which text of a
    /// law applies - a notice law's duty arises when the breach is discovered.
    pub found_at: i64,
    /// Now.
    pub now: i64,
    /// Whether a person said the organization holds this data for another: only then are the
    /// notices it owes the data's owner applied.
    pub holds_for_another: Option<bool>,
}

/// `placesMeet`: the places of a row where one of the people is known to live.
fn places_meet(rule: &BreachLawRule, places: &[BreachPlace]) -> Vec<BreachPlace> {
    rule.places
        .map(|own| {
            own.iter()
                .filter(|place| places.contains(place))
                .copied()
                .collect()
        })
        .unwrap_or_default()
}

/// `isPlaceRuledOut`: whether a person's answer of where the people live rules a row's places
/// out - a person who named only other places. "The United States" without its states rules out
/// no state.
fn is_place_ruled_out(rule: &BreachLawRule, named: Option<&[BreachPlace]>) -> bool {
    let (Some(places), Some(named)) = (rule.places, named.filter(|named| !named.is_empty())) else {
        return false;
    };
    places.iter().all(|place| {
        !named.contains(place)
            && !(place.is_us_state() && named.contains(&BreachPlace::UnitedStates))
    })
}

/// `applyBreachLaw`: one row, applied to the facts - whether it may apply, why, what a person
/// still checks, and its deadline.
pub fn apply_breach_law(
    rule: &BreachLawRule,
    facts: &LawFacts<'_>,
    due_at_of: &HashMap<BreachLawId, i64>,
) -> Obligation {
    let mut reasons: Vec<Reason> = Vec::new();
    let mut checks: Vec<Check> = Vec::new();
    let obligation = |status, reasons, checks, is_place_known| Obligation {
        rule_id: rule.id,
        status,
        reasons,
        checks,
        is_place_known,
        found_at: to_iso(facts.found_at),
        due_at: None,
        is_due_at_the_latest: None,
    };

    // The text in force on the day the exposure was found applies. A row that takes effect after
    // that day is not yet in force while its day is still to come, and does not apply once it has
    // come; a row a newer text replaced before that day does not apply either.
    if !is_in_force(rule, facts.found_at) {
        let from = day_start(rule.in_force_from);
        match from {
            Some(from) if facts.found_at < from => {
                if facts.now < from {
                    reasons.push(Reason {
                        date: rule.in_force_from.map(str::to_string),
                        ..Reason::of(ReasonKind::NotInForce)
                    });
                    return obligation(ObligationStatus::NotYetInForce, reasons, checks, false);
                }
                reasons.push(Reason {
                    date: rule.in_force_from.map(str::to_string),
                    ..Reason::of(ReasonKind::InForceAfterFound)
                });
            }
            _ => reasons.push(Reason {
                date: rule.in_force_until.map(str::to_string),
                ..Reason::of(ReasonKind::ReplacedBeforeFound)
            }),
        }
        return obligation(ObligationStatus::NotTriggered, reasons, checks, false);
    }

    // What it covers, of what the store holds.
    let held: Vec<BreachDataElement> = rule
        .data_elements
        .iter()
        .filter(|element| facts.whose.elements.contains(element))
        .copied()
        .collect();
    if held.is_empty() {
        reasons.push(
            if rule
                .data_elements
                .contains(&BreachDataElement::PersonalData)
            {
                Reason::of(ReasonKind::NoPersonalData)
            } else {
                Reason {
                    elements: Some(rule.data_elements.to_vec()),
                    ..Reason::of(ReasonKind::HoldsNoneOf)
                }
            },
        );
        return obligation(ObligationStatus::NotTriggered, reasons, checks, false);
    }

    // Where the people live.
    let met = places_meet(rule, &facts.whose.places);
    if is_place_ruled_out(rule, facts.whose.places_named.as_deref()) && met.is_empty() {
        reasons.push(Reason {
            places: Some(facts.whose.places_named.clone().unwrap_or_default()),
            ..Reason::of(ReasonKind::PeopleNamedElsewhere)
        });
        return obligation(ObligationStatus::NotTriggered, reasons, checks, false);
    }
    let is_place_known = rule.places.is_none() || !met.is_empty();
    if !met.is_empty() {
        reasons.push(Reason {
            places: Some(met),
            ..Reason::of(ReasonKind::PeopleIn)
        });
    } else if let Some(places) = rule.places {
        checks.push(Check {
            places: Some(places.to_vec()),
            ..Check::of(CheckKind::PeopleLiveIn)
        });
    }
    reasons.push(Reason {
        elements: Some(held.clone()),
        ..Reason::of(ReasonKind::Holds)
    });

    // A number the law covers only held with a name, where no name was found.
    if rule.needs_name
        && !facts.whose.has_names
        && !held
            .iter()
            .any(|element| rule.name_free_elements.contains(element))
    {
        checks.push(Check::of(CheckKind::HeldWithNames));
    }

    // How many people: a count of records is not a count of people.
    if let Some(threshold) = rule.minimum_people {
        checks.push(Check {
            threshold: Some(threshold),
            ..Check::of(CheckKind::PeopleCount)
        });
    }
    if let Some(count) = rule.fewer_people_than {
        checks.push(Check {
            count: Some(count),
            ..Check::of(CheckKind::FewerPeopleThan)
        });
    }
    if rule.minimum_people.is_some() || rule.fewer_people_than.is_some() {
        if let Some(records) = facts.whose.records {
            reasons.push(Reason {
                records: Some(records),
                ..Reason::of(ReasonKind::Records)
            });
        }
    }

    // Whether anyone read it. Reads logged and the logs read: reads from outside answer the
    // check; none found leaves it a person's to make.
    match facts.reads.logged {
        ReadsLogged::NotLogged => reasons.push(Reason::of(ReasonKind::ReadsNotLogged)),
        ReadsLogged::Unknown => reasons.push(Reason::of(ReasonKind::ReadsUnknown)),
        ReadsLogged::Logged => match (facts.reads.is_read_from_outside, &facts.reads.from_logs) {
            (Some(true), Some(logs)) => reasons.push(Reason {
                records: i64::try_from(logs.reads_from_outside().reads).ok(),
                ..Reason::of(ReasonKind::ReadFromOutsideLogged)
            }),
            _ => checks.push(Check::of(CheckKind::ReadFromOutside)),
        },
    }
    for condition in rule.conditions {
        checks.push(Check {
            condition: Some(*condition),
            ..Check::of(CheckKind::Condition)
        });
    }
    let due_at = breach_due_at(rule, facts.found_at, due_at_of);
    let mut applied = obligation(ObligationStatus::MayApply, reasons, checks, is_place_known);
    applied.due_at = due_at.map(to_iso);
    applied.is_due_at_the_latest = (rule.deadline.start == BreachDeadlineStart::PeopleNotified
        && due_at.is_some())
    .then_some(true);
    applied
}

/// `isBreachLawForFacts`: whether a row is one of this exposure's - not one a newer text replaced
/// before it was found (the newer text's row stands in its place), and a notice to the data's
/// owner only once a person says the organization holds the data for another.
pub fn is_for_facts(rule: &BreachLawRule, found_at: i64, holds_for_another: Option<bool>) -> bool {
    if is_replaced_on(rule, found_at) {
        return false;
    }
    !rule.for_data_holders || holds_for_another == Some(true)
}

/// `getDueOrder`: when a notice is due, for putting notices in order - its deadline's moment or,
/// for one the law asks for immediately, the moment it is counted from. `i64::MAX` (Node's
/// infinity) for one with no length of time, and for a row the table does not hold.
fn due_order(obligation: &Obligation, rules: &[BreachLawRule]) -> i64 {
    if let Some(due_at) = &obligation.due_at {
        return time_of_text(Some(due_at)).unwrap_or(i64::MAX);
    }
    let immediately = rules
        .iter()
        .find(|rule| rule.id == obligation.rule_id)
        .is_some_and(|rule| rule.deadline.unit == BreachDeadlineUnit::Immediately);
    if immediately {
        return time_of_text(Some(&obligation.found_at)).unwrap_or(i64::MAX);
    }
    i64::MAX
}

/// `applyBreachLaws`: the table's rows of this exposure applied to the facts - what may apply
/// first, the soonest deadline first (one owed immediately before any counted in hours or days,
/// those whose place is known before those that depend on where the people live), then what has
/// no length of time, what is not in force yet, and what the facts rule out, each in the table's
/// order.
pub fn apply_breach_laws(facts: &LawFacts<'_>, rules: &[BreachLawRule]) -> Vec<Obligation> {
    let mut due_at_of: HashMap<BreachLawId, i64> = HashMap::new();
    let mut obligations: Vec<Obligation> = Vec::new();
    let applied: Vec<&BreachLawRule> = rules
        .iter()
        .filter(|rule| is_for_facts(rule, facts.found_at, facts.holds_for_another))
        .collect();
    // A notice counted from another comes after it: two passes over the table.
    for rule in &applied {
        if rule.deadline.start == BreachDeadlineStart::PeopleNotified {
            continue;
        }
        let obligation = apply_breach_law(rule, facts, &HashMap::new());
        if let Some(due_at) = obligation
            .due_at
            .as_deref()
            .and_then(|at| time_of_text(Some(at)))
        {
            due_at_of.insert(rule.id, due_at);
        }
        obligations.push(obligation);
    }
    for rule in &applied {
        if rule.deadline.start == BreachDeadlineStart::PeopleNotified {
            obligations.push(apply_breach_law(rule, facts, &due_at_of));
        }
    }
    let order: HashMap<BreachLawId, usize> = rules
        .iter()
        .enumerate()
        .map(|(index, rule)| (rule.id, index))
        .collect();
    // A stable sort, as JavaScript's.
    obligations.sort_by(|a, b| {
        if a.status != b.status {
            return a.status.order().cmp(&b.status.order());
        }
        if a.status == ObligationStatus::MayApply {
            if a.is_place_known != b.is_place_known {
                return if a.is_place_known {
                    Ordering::Less
                } else {
                    Ordering::Greater
                };
            }
            let (a_due, b_due) = (due_order(a, rules), due_order(b, rules));
            if a_due != b_due {
                return a_due.cmp(&b_due);
            }
        }
        let at = |id: &BreachLawId| order.get(id).copied().unwrap_or(0);
        at(&a.rule_id).cmp(&at(&b.rule_id))
    });
    obligations
}

/// `getMostUrgentObligation`: the obligation to read first - of those that may apply where the
/// people are known to live, or wherever they live, the one due soonest, one the law asks for
/// immediately before any counted in hours or days. None when none with a deadline is known to
/// apply: the people's places decide it.
pub fn most_urgent_obligation<'a>(
    obligations: &'a [Obligation],
    rules: &[BreachLawRule],
) -> Option<&'a Obligation> {
    let mut known: Vec<&Obligation> = obligations
        .iter()
        .filter(|obligation| {
            obligation.status == ObligationStatus::MayApply
                && obligation.is_place_known
                && due_order(obligation, rules) != i64::MAX
        })
        .collect();
    known.sort_by_key(|obligation| due_order(obligation, rules));
    known.first().copied()
}

/// What the table does not cover (`UncoveredLawKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UncoveredLawKind {
    /// People in countries the table has no rows for, by the data.
    OtherCountries,
    /// A person said some of the people live elsewhere.
    PeopleElsewhere,
    /// The US jurisdictions whose statutes the table has no rows for.
    OtherUsStates,
    /// Where the organization is established can bring in a law whatever the people's countries.
    Establishment,
    /// Contracts, sector rules and other obligations.
    ContractsAndSectors,
    /// The card brands that publish no deadline of their own.
    OtherCardBrands,
    /// Nobody said whether the organization holds this data for another.
    DataHeldForAnother,
}

impl UncoveredLawKind {
    /// As Node writes it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OtherCountries => "OtherCountries",
            Self::PeopleElsewhere => "PeopleElsewhere",
            Self::OtherUsStates => "OtherUsStates",
            Self::Establishment => "Establishment",
            Self::ContractsAndSectors => "ContractsAndSectors",
            Self::OtherCardBrands => "OtherCardBrands",
            Self::DataHeldForAnother => "DataHeldForAnother",
        }
    }

    /// `UNCOVERED_LAW_WORDS`: what it means, as a key the Dashboard words.
    pub const fn words(self) -> &'static str {
        match self {
            Self::OtherCountries => "Its data is about people in {{countries}}, whose breach laws this assessment does not cover.",
            Self::PeopleElsewhere => "You said some of the people live somewhere this assessment does not cover: check that place's breach law.",
            Self::OtherUsStates => "It does not cover the breach laws of {{states}}, whose statutes could not be read from an official source: check them yourself.",
            Self::Establishment => "Where your organization is established can bring in GDPR, UK GDPR or another law, whatever the people's countries.",
            Self::ContractsAndSectors => "Contracts with customers and partners, and sector rules such as banking, insurance and telecoms regulators', can set deadlines of their own.",
            Self::OtherCardBrands => "Of the card brands, it covers Visa, Mastercard and American Express, which publish their deadlines. Discover, JCB and UnionPay set theirs in agreements they do not publish: ask your acquirer.",
            Self::DataHeldForAnother => "If your organization holds this data for another, the law may ask you to tell the data's owner. Say whose data it is on the Was It a Breach? card to see those notices.",
        }
    }
}

/// What the table does not cover (`UncoveredLaw`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UncoveredLaw {
    /// What kind.
    pub kind: UncoveredLawKind,
    /// The countries it names.
    pub countries: Option<Vec<String>>,
    /// The US states it names, for `OtherUsStates`.
    pub states: Option<Vec<BreachPlace>>,
}

impl UncoveredLaw {
    fn of(kind: UncoveredLawKind) -> Self {
        Self {
            kind,
            countries: None,
            states: None,
        }
    }

    /// As the server answers it.
    pub fn to_json(&self) -> Value {
        let mut out = Map::from_iter([("kind".to_string(), json!(self.kind.as_str()))]);
        if let Some(countries) = &self.countries {
            out.insert("countries".to_string(), json!(countries));
        }
        if let Some(states) = &self.states {
            out.insert(
                "states".to_string(),
                json!(states
                    .iter()
                    .map(|place| place.as_str())
                    .collect::<Vec<_>>()),
            );
        }
        Value::Object(out)
    }
}

/// `isUsStateUnknown`: whether the people may live in a US state nobody named - nobody said where
/// they live, a person said the United States without its states (or "another US state"), or the
/// data shows people in the United States while nobody named a state.
fn is_us_state_unknown(whose: &WhoseData) -> bool {
    let Some(named) = &whose.places_named else {
        return true;
    };
    if named.contains(&BreachPlace::UnitedStates) || named.contains(&BreachPlace::OtherUsState) {
        return true;
    }
    whose
        .countries_from_data
        .iter()
        .any(|country| country == "US")
        && !named.iter().any(|place| place.is_us_state())
}

/// `getUncoveredLaws`: what the table does not cover, said so nobody reads silence as "no
/// obligation". `uncovered_states` is the table's own but for a test; `holds_for_another` is none
/// while nobody said whether the organization holds the data for another.
pub fn uncovered_laws(
    whose: &WhoseData,
    uncovered_states: &[BreachPlace],
    holds_for_another: Option<bool>,
) -> Vec<UncoveredLaw> {
    let mut uncovered: Vec<UncoveredLaw> = Vec::new();
    let elsewhere: Vec<String> = whose
        .countries_from_data
        .iter()
        .filter(|country| breach_place_of_country(country) == BreachPlace::Elsewhere)
        .cloned()
        .collect();
    if !elsewhere.is_empty() {
        uncovered.push(UncoveredLaw {
            countries: Some(elsewhere),
            ..UncoveredLaw::of(UncoveredLawKind::OtherCountries)
        });
    }
    if whose
        .places_named
        .as_ref()
        .is_some_and(|named| named.contains(&BreachPlace::Elsewhere))
    {
        uncovered.push(UncoveredLaw::of(UncoveredLawKind::PeopleElsewhere));
    }
    // The US jurisdictions the table has no rows for: every one while the state is not known, or
    // those a person named.
    let is_state_unknown = is_us_state_unknown(whose);
    let states_left_out: Vec<BreachPlace> = uncovered_states
        .iter()
        .filter(|place| {
            is_state_unknown
                || whose
                    .places_named
                    .as_ref()
                    .is_some_and(|named| named.contains(place))
        })
        .copied()
        .collect();
    if !states_left_out.is_empty() {
        uncovered.push(UncoveredLaw {
            states: Some(states_left_out),
            ..UncoveredLaw::of(UncoveredLawKind::OtherUsStates)
        });
    }
    // Card data: the brands whose rules are only in their agreements.
    if whose.elements.contains(&BreachDataElement::CardData) {
        uncovered.push(UncoveredLaw::of(UncoveredLawKind::OtherCardBrands));
    }
    // The notices to the data's owner, while nobody said whether the organization holds this
    // data for another: only data a breach law covers can owe one.
    if holds_for_another.is_none() && !whose.elements.is_empty() {
        uncovered.push(UncoveredLaw::of(UncoveredLawKind::DataHeldForAnother));
    }
    uncovered.push(UncoveredLaw::of(UncoveredLawKind::Establishment));
    uncovered.push(UncoveredLaw::of(UncoveredLawKind::ContractsAndSectors));
    uncovered
}

/// `getUncoveredLaws` with the table's own uncovered states.
pub fn the_uncovered_laws(whose: &WhoseData, holds_for_another: Option<bool>) -> Vec<UncoveredLaw> {
    uncovered_laws(whose, &uncovered_us_states(), holds_for_another)
}

/// `isPlaceUnknown`: whether the facts tell where any of the people live.
pub fn is_place_unknown(whose: &WhoseData) -> bool {
    whose.places.is_empty()
}

#[cfg(test)]
mod tests {
    use super::super::breach_laws::{covered_places, BREACH_LAW_RULES};
    use super::*;

    /// `applyBreachLaws` over the whole table.
    fn apply_the_breach_laws(facts: &LawFacts<'_>) -> Vec<Obligation> {
        apply_breach_laws(facts, &BREACH_LAW_RULES)
    }

    /// `getCoveredPlaces`: the places the table covers that the people may live in, for the question
    /// "Where do the people live?".
    fn the_covered_places() -> Vec<BreachPlace> {
        covered_places()
    }

    /// 2026-12-01T00:00:00.000Z, a Tuesday.
    const T0: i64 = 1_796_083_200_000;

    fn reads(logged: ReadsLogged) -> Reads {
        Reads {
            logged,
            is_public: true,
            outside_accounts: 0,
            outside_accounts_used_in_window: 0,
            is_treated_as_read: logged != ReadsLogged::Logged,
            from_logs: None,
            is_from_logs_current: None,
            is_read_from_outside: None,
        }
    }

    fn whose(
        places: &[BreachPlace],
        named: Option<&[BreachPlace]>,
        elements: &[BreachDataElement],
    ) -> WhoseData {
        WhoseData {
            places: places.to_vec(),
            places_named: named.map(<[BreachPlace]>::to_vec),
            elements: elements.to_vec(),
            records: Some(1_200),
            ..WhoseData::default()
        }
    }

    fn rule(id: BreachLawId) -> &'static BreachLawRule {
        super::super::breach_laws::breach_law_rule(id).unwrap_or(&BREACH_LAW_RULES[0])
    }

    #[test]
    fn business_days_skip_the_weekend_in_utc() {
        // Friday 2026-12-04 plus one business day is Monday 2026-12-07.
        let friday = T0 + 3 * DAY_IN_MS;
        assert_eq!(add_business_days(friday, 1), friday + 3 * DAY_IN_MS);
        assert_eq!(add_business_days(T0, 0), T0);
        assert_eq!(add_business_days(T0, -2), T0);
        assert_eq!(add_business_days(T0, 5), T0 + 7 * DAY_IN_MS);
    }

    #[test]
    fn gdpr_s_72_hours_count_from_when_the_exposure_was_found() {
        let whose = whose(
            &[BreachPlace::Eea],
            None,
            &[BreachDataElement::PersonalData],
        );
        let reads = reads(ReadsLogged::NotLogged);
        let facts = LawFacts {
            whose: &whose,
            reads: &reads,
            found_at: T0,
            now: T0 + HOUR_IN_MS,
            holds_for_another: None,
        };
        let gdpr = apply_breach_law(rule(BreachLawId::GdprAuthority), &facts, &HashMap::new());
        assert_eq!(gdpr.status, ObligationStatus::MayApply);
        assert!(gdpr.is_place_known);
        assert_eq!(gdpr.due_at.as_deref(), Some("2026-12-04T00:00:00.000Z"));
        assert_eq!(
            gdpr.reasons
                .iter()
                .map(|reason| reason.kind)
                .collect::<Vec<_>>(),
            vec![
                ReasonKind::PeopleIn,
                ReasonKind::Holds,
                ReasonKind::ReadsNotLogged
            ]
        );
        assert_eq!(
            gdpr.checks
                .iter()
                .map(|check| check.kind)
                .collect::<Vec<_>>(),
            vec![CheckKind::Condition]
        );
        assert_eq!(
            gdpr.to_json()["checks"][0],
            json!({ "kind": "Condition", "condition": "RiskToPeople" })
        );
        // Of the whole table, GDPR's notice to the authority is due first, and the most urgent.
        let obligations = apply_the_breach_laws(&facts);
        assert_eq!(
            obligations.first().map(|obligation| obligation.rule_id),
            Some(BreachLawId::GdprAuthority)
        );
        assert_eq!(
            most_urgent_obligation(&obligations, &BREACH_LAW_RULES)
                .map(|obligation| obligation.rule_id),
            Some(BreachLawId::GdprAuthority)
        );
        // What may apply comes before what the facts rule out.
        let statuses: Vec<u8> = obligations
            .iter()
            .map(|obligation| obligation.status.order())
            .collect();
        let mut sorted = statuses.clone();
        sorted.sort_unstable();
        assert_eq!(statuses, sorted);
        // A notice to the data's owner is left out until a person says whose data it is.
        assert!(!obligations
            .iter()
            .any(|obligation| obligation.rule_id == BreachLawId::GdprProcessor));
    }

    #[test]
    fn a_store_with_none_of_what_a_law_covers_does_not_trigger_it() {
        let whose = whose(&[BreachPlace::California], None, &[]);
        let reads = reads(ReadsLogged::Logged);
        let facts = LawFacts {
            whose: &whose,
            reads: &reads,
            found_at: T0,
            now: T0,
            holds_for_another: Some(false),
        };
        let gdpr = apply_breach_law(rule(BreachLawId::GdprAuthority), &facts, &HashMap::new());
        assert_eq!(gdpr.status, ObligationStatus::NotTriggered);
        assert_eq!(gdpr.reasons, vec![Reason::of(ReasonKind::NoPersonalData)]);
        assert_eq!(
            most_urgent_obligation(&apply_the_breach_laws(&facts), &BREACH_LAW_RULES),
            None
        );
    }

    #[test]
    fn people_a_person_placed_only_elsewhere_rule_a_law_out() {
        let named = [BreachPlace::UnitedKingdom];
        let whose = whose(
            &[BreachPlace::UnitedKingdom],
            Some(&named),
            &[BreachDataElement::PersonalData],
        );
        let reads = reads(ReadsLogged::Unknown);
        let facts = LawFacts {
            whose: &whose,
            reads: &reads,
            found_at: T0,
            now: T0,
            holds_for_another: None,
        };
        let gdpr = apply_breach_law(rule(BreachLawId::GdprAuthority), &facts, &HashMap::new());
        assert_eq!(gdpr.status, ObligationStatus::NotTriggered);
        assert_eq!(gdpr.reasons[0].kind, ReasonKind::PeopleNamedElsewhere);
        let uk = apply_breach_law(rule(BreachLawId::UkGdprAuthority), &facts, &HashMap::new());
        assert_eq!(uk.status, ObligationStatus::MayApply);
        assert!(uk
            .reasons
            .iter()
            .any(|reason| reason.kind == ReasonKind::ReadsUnknown));
        // "The United States" without its states rules out no state.
        let us = [BreachPlace::UnitedStates];
        assert!(!is_place_ruled_out(rule(BreachLawId::GdprAuthority), None));
        assert!(is_place_ruled_out(
            rule(BreachLawId::GdprAuthority),
            Some(&us)
        ));
    }

    #[test]
    fn the_text_in_force_the_day_the_exposure_was_found_applies() {
        let vermont: Vec<&BreachLawRule> = BREACH_LAW_RULES
            .iter()
            .filter(|rule| rule.family == super::super::breach_laws::BreachLawFamily::Vermont)
            .collect();
        let (old, new): (Vec<&BreachLawRule>, Vec<&BreachLawRule>) = vermont
            .into_iter()
            .partition(|rule| rule.in_force_until.is_some());
        let found_2026 = T0;
        let found_2027 = Utc
            .with_ymd_and_hms(2027, 1, 2, 0, 0, 0)
            .single()
            .map_or(0, |at| at.timestamp_millis());
        assert!(old
            .iter()
            .all(|rule| is_in_force(rule, found_2026) && !is_replaced_on(rule, found_2026)));
        assert!(old.iter().all(|rule| is_replaced_on(rule, found_2027)));
        assert!(new
            .iter()
            .all(|rule| !is_in_force(rule, found_2026) && is_in_force(rule, found_2027)));
        let whose = whose(
            &[BreachPlace::Vermont],
            None,
            &[BreachDataElement::SocialSecurityNumber],
        );
        let reads = reads(ReadsLogged::NotLogged);
        // Found in 2026, read in 2026: the text of 2027 is not yet in force.
        let facts = LawFacts {
            whose: &whose,
            reads: &reads,
            found_at: found_2026,
            now: found_2026,
            holds_for_another: Some(false),
        };
        let later = apply_breach_law(new[0], &facts, &HashMap::new());
        assert_eq!(later.status, ObligationStatus::NotYetInForce);
        assert_eq!(later.reasons[0].date.as_deref(), Some("2027-01-01"));
        // Read again in 2027, the text in force that day still applies.
        let facts = LawFacts {
            now: found_2027,
            ..facts
        };
        let later = apply_breach_law(new[0], &facts, &HashMap::new());
        assert_eq!(later.status, ObligationStatus::NotTriggered);
        assert_eq!(later.reasons[0].kind, ReasonKind::InForceAfterFound);
        // Found in 2027, the old text is not one of the exposure's at all.
        assert!(!is_for_facts(old[0], found_2027, Some(false)));
    }

    #[test]
    fn what_the_table_does_not_cover_is_said() {
        let mut data = whose(
            &[BreachPlace::UnitedStates],
            None,
            &[BreachDataElement::CardData],
        );
        data.countries_from_data = vec!["JP".to_string(), "US".to_string()];
        let uncovered = uncovered_laws(&data, &[BreachPlace::WestVirginia], None);
        assert_eq!(
            uncovered.iter().map(|law| law.kind).collect::<Vec<_>>(),
            vec![
                UncoveredLawKind::OtherCountries,
                UncoveredLawKind::OtherUsStates,
                UncoveredLawKind::OtherCardBrands,
                UncoveredLawKind::DataHeldForAnother,
                UncoveredLawKind::Establishment,
                UncoveredLawKind::ContractsAndSectors
            ]
        );
        assert_eq!(uncovered[0].countries, Some(vec!["JP".to_string()]));
        // A person named a state the table covers: no state is left out.
        data.places_named = Some(vec![BreachPlace::California]);
        data.countries_from_data = vec!["US".to_string()];
        let uncovered = uncovered_laws(&data, &[BreachPlace::WestVirginia], Some(true));
        assert_eq!(
            uncovered.iter().map(|law| law.kind).collect::<Vec<_>>(),
            vec![
                UncoveredLawKind::OtherCardBrands,
                UncoveredLawKind::Establishment,
                UncoveredLawKind::ContractsAndSectors
            ]
        );
        assert_eq!(the_uncovered_laws(&data, Some(true)), uncovered);
        assert!(!is_place_unknown(&data));
        assert_eq!(the_covered_places().len(), 57);
    }
}
