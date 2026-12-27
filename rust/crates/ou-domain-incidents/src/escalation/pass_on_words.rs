//! What escalating a page did, or would do, and why a page could not be escalated, in sentences:
//! the same ones on the pages a message's links open, in the API's answers the Dashboard and the
//! mobile app show, in a custom channel, and in a call, which says them in its person's language
//! (Node's `OnCallPagePassOn` and `OnCallPassOnWords`).

use super::{PassOnOutcome, PassOnOutcomeKind, PassOnRefusal, PassOnResult, PassOnRuleInfo};
use crate::node_dates::{date_in_timezone, prefers_twelve_hour, zone_abbreviation};
use crate::state::PersonInWords;
use chrono::{DateTime, Utc};
use ou_i18n::dates::{Clock, DateShape};
use ou_i18n::{ServerTranslator, DEFAULT_LANGUAGE};
use ou_tz::Tz;

/// A space no line breaks at.
const NO_BREAK_SPACE: &str = "\u{a0}";

/// Whoever reads the words, or is read them.
#[derive(Debug, Clone, Copy)]
pub struct PassOnReader<'a> {
    /// The time zone they read times in; UTC without one.
    pub timezone: Option<&'a str>,
    /// The clock they read times on ("24-hour"); the 12-hour one without a choice.
    pub clock_format: Option<&'a str>,
    /// When they read it: a time on another day is told with its day.
    pub now: DateTime<Utc>,
}

impl<'a> PassOnReader<'a> {
    /// `person`, who reads it at `now`.
    pub(crate) fn new(person: &'a PersonInWords, now: DateTime<Utc>) -> Self {
        Self {
            timezone: person.timezone.as_deref(),
            clock_format: person.clock_format.as_deref(),
            now,
        }
    }
}

/// The words for one reader.
#[derive(Debug, Clone, Copy)]
pub struct PassOnWords<'a> {
    translator: ServerTranslator,
    reader: PassOnReader<'a>,
    /// The clock a time is on.
    clock: Clock,
    /// Whether a level's place ("Level 2 of 3") and a time stay on one line each.
    is_on_screen: bool,
}

impl<'a> PassOnWords<'a> {
    /// In English, for a screen, often a phone's.
    pub fn on_screen(reader: PassOnReader<'a>) -> Self {
        Self {
            translator: ServerTranslator::plain(Some(DEFAULT_LANGUAGE)),
            reader,
            clock: Clock::twelve_hour(prefers_twelve_hour(reader.clock_format)),
            is_on_screen: true,
        }
    }

    /// For a call, in the language of `translator`. It says a time the same way to everybody: the
    /// clock somebody chose is for the times they read.
    pub fn spoken(translator: ServerTranslator, reader: PassOnReader<'a>) -> Self {
        Self {
            translator,
            reader,
            clock: Clock::TwelveHour,
            is_on_screen: false,
        }
    }

    /// What came of escalating a page about `record` ("Incident INC-42"), or why it was not.
    pub fn answer(&self, answer: &PassOnOutcome, record: Option<&str>) -> String {
        match answer.result.as_ref().filter(|_| answer.passed_on) {
            Some(result) => self.sentence(result),
            None => pass_on_refusal(
                &self.translator,
                answer.refusal.unwrap_or(PassOnRefusal::NotPaged),
                answer.acknowledged_by_name.as_deref(),
                record,
            ),
        }
    }

    /// What escalating did, or would do (`getOnCallPassOnSentence`). That the person is not paged
    /// again is no part of it: each place says so itself, once.
    pub fn sentence(&self, result: &PassOnResult) -> String {
        let words = &self.translator;
        let level = self.level(result.rule.as_ref(), result.rule_count);
        let of_level = |known: &str, unknown: &str| match &level {
            Some(level) => words.translate_template(known, &[("level", level)]),
            None => words.translate_text(unknown),
        };
        match (result.outcome, result.is_preview) {
            (PassOnOutcomeKind::NextRulePaged, true) => of_level(
                "This will immediately page {{level}}, without waiting.",
                "This will immediately page the next level, without waiting.",
            ),
            (PassOnOutcomeKind::NextRulePaged, false) => match &level {
                Some(level) if !result.paged_names.is_empty() => words.translate_template(
                    "The policy is now paging {{level}}: {{names}}.",
                    &[
                        ("level", level),
                        ("names", &join_names(&result.paged_names, words)),
                    ],
                ),
                _ => of_level(
                    "The policy is now paging {{level}}.",
                    "The policy is now paging the next level.",
                ),
            },
            (PassOnOutcomeKind::PolicyStartedAgain, true) => of_level(
                "There is no level after yours, so this will immediately page {{level}} again, without waiting.",
                "There is no level after yours, so this will immediately page the first level again, without waiting.",
            ),
            (PassOnOutcomeKind::PolicyStartedAgain, false) => of_level(
                "There was no level after yours, so the policy started over and is paging {{level}} again.",
                "There was no level after yours, so the policy started over and is paging the first level again.",
            ),
            (PassOnOutcomeKind::OthersStillPaged, _) => self.others_still_paged(result),
            (PassOnOutcomeKind::AlreadyEscalated, _) => of_level(
                "The policy has moved on already and is paging {{level}} now.",
                "The policy has moved on already and is paging a later level now.",
            ),
            (PassOnOutcomeKind::PagingStopped, true) => words.translate_text(if result.is_direct_page {
                "Nobody else is being paged: paging stops, and somebody needs to take it."
            } else {
                "Nobody else is left to page: paging stops, and somebody needs to take it."
            }),
            (PassOnOutcomeKind::PagingStopped, false) => words.translate_text(
                "Nobody else is left to page, so paging stopped. Somebody needs to take it.",
            ),
        }
    }

    fn others_still_paged(&self, result: &PassOnResult) -> String {
        let words = &self.translator;
        let names = match result.still_paged_names.as_slice() {
            [] if words.language() == DEFAULT_LANGUAGE => "Somebody else".to_string(),
            [] => words.translate_text("Someone"),
            names => join_names(names, words),
        };
        let still = words.translate_plural(
            "{{names}} is still being paged.",
            "{{names}} are still being paged.",
            i64::try_from(result.still_paged_names.len().max(1)).unwrap_or(i64::MAX),
            &[("names", &names)],
        );
        let Some(next_step_at) = result.next_step_at.filter(|_| !result.is_direct_page) else {
            return still;
        };
        let time = self.time(next_step_at);
        let then = match self.level(result.next_rule.as_ref(), result.rule_count) {
            Some(level) => words.translate_template(
                "If nobody acknowledges by {{time}}, the policy pages {{level}} next.",
                &[("time", &time), ("level", &level)],
            ),
            None => words.translate_template(
                "If nobody acknowledges by {{time}}, the policy moves on.",
                &[("time", &time)],
            ),
        };
        format!("{still} {then}")
    }

    /// A level as every sentence names it (`getOnCallPassOnLevelLabel`): "Platform leads (Level 2
    /// of 3)", or "Level 2 of 3" when it has no name of its own. `None` for one that is unknown.
    pub fn level(&self, rule: Option<&PassOnRuleInfo>, rule_count: usize) -> Option<String> {
        let rule = rule.filter(|rule| rule.order > 0)?;
        let words = &self.translator;
        let order = rule.order.to_string();
        let count = rule_count
            .max(usize::try_from(rule.order).unwrap_or_default())
            .to_string();
        let place = [("order", order.as_str()), ("count", count.as_str())];
        let own_name = Some(rule.name.trim()).filter(|name| {
            !name.is_empty() && !name.eq_ignore_ascii_case(&format!("Level {}", rule.order))
        });
        if self.is_on_screen {
            let place =
                self.on_one_line(&words.translate_template("Level {{order}} of {{count}}", &place));
            return Some(own_name.map_or(place.clone(), |name| format!("{name} ({place})")));
        }
        Some(match own_name {
            Some(name) => words.translate_template(
                "{{name}} (Level {{order}} of {{count}})",
                &[("name", name), place[0], place[1]],
            ),
            None => words.translate_template("Level {{order}} of {{count}}", &place),
        })
    }

    /// When the policy goes on, on the reader's clock (`getOnCallPassOnTime`): "5:28 AM UTC" or
    /// "05:28 UTC", and "Oct 17, 2026, 12:10 AM UTC" on another day than today.
    fn time(&self, at: DateTime<Utc>) -> String {
        let zone = self.zone();
        let time = if self.is_today(at) {
            let time_of_day = match self.clock {
                Clock::TwelveHour => "%-I:%M %p",
                Clock::TwentyFourHour => "%H:%M",
            };
            format!(
                "{} {}",
                at.with_timezone(&zone).format(time_of_day),
                zone_abbreviation(zone, at)
            )
        } else {
            date_in_timezone(
                at,
                zone.name(),
                DateShape::day_and_time(self.clock),
                self.translator.language(),
            )
        };
        self.on_one_line(&time)
    }

    /// When something was done, in English (`getOnCallAcknowledgePageMoment`): "at 5:28 AM UTC",
    /// and "on Oct 17, 2026, 12:10 AM UTC" on another day than today.
    pub(crate) fn moment(&self, at: DateTime<Utc>) -> String {
        let preposition = if self.is_today(at) { "at" } else { "on" };
        format!("{preposition} {}", self.time(at))
    }

    /// The reader's time zone: UTC for one that nobody knows.
    fn zone(&self) -> Tz {
        let name = self.reader.timezone.unwrap_or_default();
        name.trim().parse().unwrap_or(ou_tz::UTC)
    }

    fn is_today(&self, at: DateTime<Utc>) -> bool {
        let zone = self.zone();
        let today = self.reader.now.with_timezone(&zone).date_naive();
        at.with_timezone(&zone).date_naive() == today
    }

    fn on_one_line(&self, phrase: &str) -> String {
        if self.is_on_screen {
            phrase.replace(' ', NO_BREAK_SPACE)
        } else {
            phrase.to_string()
        }
    }
}

/// Why a page was not escalated, in the language of `words` (`getOnCallPassOnRefusalSentence`):
/// about `record` ("Incident INC-42"), "It" without one, when somebody acknowledged that.
pub fn pass_on_refusal(
    words: &ServerTranslator,
    refusal: PassOnRefusal,
    acknowledged_by: Option<&str>,
    record: Option<&str>,
) -> String {
    if refusal != PassOnRefusal::RecordAcknowledged {
        return words.translate_text(refusal.sentence());
    }
    let who = acknowledged_by.map(str::trim).filter(|who| !who.is_empty());
    let record = record.unwrap_or("It");
    match (who, words.language() == DEFAULT_LANGUAGE) {
        (Some(who), true) => {
            format!("{record} was already acknowledged by {who}, so there is nothing to escalate.")
        }
        (None, true) => {
            format!("{record} is already acknowledged, so there is nothing to escalate.")
        }
        (Some(who), false) => words.translate_template(
            "{{name}} acknowledged it already, so there is nothing to escalate.",
            &[("name", who)],
        ),
        (None, false) => words
            .translate_text("Somebody acknowledged it already, so there is nothing to escalate."),
    }
}

/// "Alex, Sam and Kim", in `words`' language (`joinOnCallPassOnNames`).
fn join_names(names: &[String], words: &ServerTranslator) -> String {
    match names {
        [] => String::new(),
        [only] => only.clone(),
        [first, second] => words.translate_template(
            "{{first}} and {{second}}",
            &[("first", first), ("second", second)],
        ),
        [head @ .., second, third] => words.translate_template(
            "{{first}}, {{second}} and {{third}}",
            &[
                ("first", &head.join(", ")),
                ("second", second),
                ("third", third),
            ],
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(hour: u32, minute: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 10, 16, hour, minute, 0)
            .single()
            .unwrap_or_default()
    }

    /// Who reads it on October 16, 2026, at 3 PM UTC.
    fn reader<'a>(timezone: Option<&'a str>, clock_format: Option<&'a str>) -> PassOnReader<'a> {
        PassOnReader {
            timezone,
            clock_format,
            now: at(15, 0),
        }
    }

    fn rule(order: i32, name: &str) -> Option<PassOnRuleInfo> {
        Some(PassOnRuleInfo {
            order,
            name: name.to_string(),
        })
    }

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_string()).collect()
    }

    /// Node's words, before and after. Its sentences keep a level's place and a time on one line.
    #[test]
    fn every_outcome_is_said_in_nodes_words_before_and_after() {
        use PassOnOutcomeKind::{
            AlreadyEscalated, NextRulePaged, OthersStillPaged, PagingStopped, PolicyStartedAgain,
        };
        let of = |outcome, is_preview| PassOnResult {
            outcome,
            is_preview,
            rule_count: 3,
            ..PassOnResult::default()
        };
        for (result, sentence) in [
            (
                PassOnResult {
                    rule: rule(2, "Platform leads"),
                    ..of(NextRulePaged, true)
                },
                "This will immediately page Platform leads (Level_2_of_3), without waiting.",
            ),
            (
                PassOnResult {
                    rule: rule(2, "Level 2"),
                    ..of(NextRulePaged, true)
                },
                "This will immediately page Level_2_of_3, without waiting.",
            ),
            (
                of(NextRulePaged, true),
                "This will immediately page the next level, without waiting.",
            ),
            (
                PassOnResult {
                    rule: rule(2, "Platform leads"),
                    paged_names: names(&["Sam Lee", "Kim Wu"]),
                    ..of(NextRulePaged, false)
                },
                "The policy is now paging Platform leads (Level_2_of_3): Sam Lee and Kim Wu.",
            ),
            (
                PassOnResult {
                    rule: rule(4, ""),
                    ..of(NextRulePaged, false)
                },
                "The policy is now paging Level_4_of_4.",
            ),
            (
                PassOnResult {
                    paged_names: names(&["Sam Lee"]),
                    ..of(NextRulePaged, false)
                },
                "The policy is now paging the next level.",
            ),
            (
                PassOnResult {
                    rule: rule(1, "First"),
                    ..of(PolicyStartedAgain, true)
                },
                "There is no level after yours, so this will immediately page First (Level_1_of_3) again, without waiting.",
            ),
            (
                PassOnResult {
                    rule: rule(1, "First"),
                    ..of(PolicyStartedAgain, false)
                },
                "There was no level after yours, so the policy started over and is paging First (Level_1_of_3) again.",
            ),
            (
                PassOnResult {
                    still_paged_names: names(&["Bob Smith"]),
                    next_rule: rule(3, ""),
                    next_step_at: Some(at(15, 27)),
                    ..of(OthersStillPaged, true)
                },
                "Bob Smith is still being paged. If nobody acknowledges by 3:27_PM_UTC, the policy pages Level_3_of_3 next.",
            ),
            (
                PassOnResult {
                    still_paged_names: names(&["Ana", "Bob", "Carl", "Dee"]),
                    next_step_at: Some(at(15, 27)),
                    ..of(OthersStillPaged, false)
                },
                "Ana, Bob, Carl and Dee are still being paged. If nobody acknowledges by 3:27_PM_UTC, the policy moves on.",
            ),
            (
                PassOnResult {
                    still_paged_names: names(&["Bob Smith"]),
                    next_step_at: Some(at(15, 27)),
                    is_direct_page: true,
                    ..of(OthersStillPaged, false)
                },
                "Bob Smith is still being paged.",
            ),
            (
                PassOnResult {
                    rule: rule(3, "Managers"),
                    ..of(AlreadyEscalated, true)
                },
                "The policy has moved on already and is paging Managers (Level_3_of_3) now.",
            ),
            (
                of(AlreadyEscalated, false),
                "The policy has moved on already and is paging a later level now.",
            ),
            (
                of(PagingStopped, true),
                "Nobody else is left to page: paging stops, and somebody needs to take it.",
            ),
            (
                PassOnResult {
                    is_direct_page: true,
                    ..of(PagingStopped, true)
                },
                "Nobody else is being paged: paging stops, and somebody needs to take it.",
            ),
            (
                of(PagingStopped, false),
                "Nobody else is left to page, so paging stopped. Somebody needs to take it.",
            ),
        ] {
            assert_eq!(
                PassOnWords::on_screen(reader(None, None)).sentence(&result),
                sentence.replace('_', NO_BREAK_SPACE)
            );
        }
    }

    #[test]
    fn a_time_is_on_the_reader_s_clock_and_has_its_day_when_that_is_not_today() {
        for (timezone, next_step_at, twelve, twenty_four) in [
            (None, at(15, 27), "3:27 PM UTC", "15:27 UTC"),
            (None, at(5, 28), "5:28 AM UTC", "05:28 UTC"),
            (
                Some("Europe/Berlin"),
                at(15, 27),
                "5:27 PM CEST",
                "17:27 CEST",
            ),
            (Some("Nope/Zone"), at(15, 27), "3:27 PM UTC", "15:27 UTC"),
            (
                Some("America/Sao_Paulo"),
                at(15, 27),
                "12:27 PM GMT-03",
                "12:27 GMT-03",
            ),
            (
                Some("Asia/Tokyo"),
                at(14, 59),
                "Oct 16, 2026, 11:59 PM JST",
                "Oct 16, 2026, 23:59 JST",
            ),
            (Some("Asia/Tokyo"), at(15, 27), "12:27 AM JST", "00:27 JST"),
        ] {
            for (clock_format, time) in [
                (None, twelve),
                (Some("12-hour"), twelve),
                (Some("24-hour"), twenty_four),
            ] {
                let words = PassOnWords::on_screen(reader(timezone, clock_format));
                assert_eq!(
                    words.time(next_step_at),
                    time.replace(' ', NO_BREAK_SPACE),
                    "{timezone:?}, {clock_format:?}"
                );
            }
        }
    }

    #[test]
    fn a_refusal_names_the_record_and_who_acknowledged_it() {
        use PassOnRefusal::{AlreadyPassedOn, NotPaged, RecordAcknowledged};
        let english = ServerTranslator::plain(Some(DEFAULT_LANGUAGE));
        for (refusal, who, record, sentence) in [
            (
                RecordAcknowledged,
                Some("Ana Lopez"),
                Some("Incident INC-42"),
                "Incident INC-42 was already acknowledged by Ana Lopez, so there is nothing to escalate.",
            ),
            (
                RecordAcknowledged,
                Some(" "),
                None,
                "It is already acknowledged, so there is nothing to escalate.",
            ),
            (
                AlreadyPassedOn,
                Some("Ana Lopez"),
                Some("Incident INC-42"),
                "You escalated it already, so you will not be paged again for it.",
            ),
            (
                NotPaged,
                None,
                None,
                "You are not being paged about this right now.",
            ),
        ] {
            assert_eq!(pass_on_refusal(&english, refusal, who, record), sentence);
        }
    }

    /// A call says the same in its person's language, with plain spaces.
    #[test]
    fn a_call_says_it_with_plain_spaces_and_in_its_language() {
        let result = PassOnResult {
            outcome: PassOnOutcomeKind::NextRulePaged,
            rule: rule(2, "Platform leads"),
            rule_count: 3,
            ..PassOnResult::default()
        };
        let spoken = |language: &str| {
            let translator = ServerTranslator::plain(Some(language));
            PassOnWords::spoken(translator, reader(None, None)).sentence(&result)
        };
        assert_eq!(
            spoken("en"),
            "The policy is now paging Platform leads (Level 2 of 3)."
        );
        let german = spoken("de");
        assert_ne!(german, spoken("en"));
        assert!(german.contains("Platform leads"), "{german}");
    }
}
