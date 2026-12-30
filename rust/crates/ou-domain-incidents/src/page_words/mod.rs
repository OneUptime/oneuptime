//! What a page says, in the language of the person it pages: what happened, how bad it is, why it
//! reaches them and what they can do (`Types/OnCallDutyPolicy/OnCallPageWords.ts`,
//! `OnCallPersonPage.ts`, `OnCallObserverPage.ts`, `OnCallAcknowledgementTimeout.ts`). Its push
//! message is here, its email in [`email`], its message in a chat in [`chat`], its text message in
//! [`sms`], its call in [`call`]. What it says of a record that is not new is in [`open_since`]. A
//! page that only tests how somebody is reached has words of its own ([`test_page`]), and so has
//! what goes out in place of several that were held ([`summary`]).

pub(crate) mod call;
pub(crate) mod chat;
pub(crate) mod email;
pub(crate) mod open_since;
pub(crate) mod sms;
pub(crate) mod summary;
pub(crate) mod test_page;

use crate::policy_runs::execute_pending::PendingRecordKind;
use open_since::OpenSince;
use ou_i18n::figures::format_number;
use ou_i18n::{fill_placeholders, isolate_value_for_reader, ServerTranslator};
use ou_notifications::installation_brand;
use std::borrow::Cow;

/// What a policy pages again about: a record that somebody acknowledged and nobody resolved.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PagedAgain {
    /// How long after it was acknowledged, where the policy says so.
    pub(crate) after_minutes: Option<u32>,
}

/// A page that somebody asked for, and through what it reaches the person.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct AskedFor {
    /// Who paged: their name, or their email address.
    pub(crate) by: String,
    /// The team the person was paged as a member of.
    pub(crate) team: String,
    /// The schedule the person was paged as on call in.
    pub(crate) schedule: String,
    /// What whoever paged wrote.
    pub(crate) message: String,
    /// The on-call policy they started, for a page of a policy.
    pub(crate) policy: String,
    /// The policy's level that pages the person.
    pub(crate) level: Option<i32>,
}

/// A page, as its words need it.
#[derive(Debug, Clone)]
pub(crate) struct PageWords<'a> {
    pub(crate) translator: ServerTranslator,
    pub(crate) kind: PendingRecordKind,
    /// "INC-42", or "#42" where the project has no prefix.
    pub(crate) number: &'a str,
    pub(crate) title: &'a str,
    pub(crate) project: &'a str,
    /// What its severity is called, in the page's language where the name is OneUptime's own.
    pub(crate) severity: &'a str,
    pub(crate) again: Option<PagedAgain>,
    /// Since when its record is open. None when that is not known.
    pub(crate) open_since: Option<&'a OpenSince>,
    pub(crate) asked_for: Option<&'a AskedFor>,
    /// Paged to be kept informed: there is nothing to escalate.
    pub(crate) is_observer: bool,
}

/// Where the person opens the record and answers the page.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PageLinks<'a> {
    /// The record in the Dashboard.
    pub(crate) view: &'a str,
    /// Where the page is acknowledged, or an observer says that they have seen it.
    pub(crate) acknowledge: &'a str,
    pub(crate) escalate: &'a str,
}

/// How many characters of a record's title and of a message are said.
#[derive(Debug, Clone, Copy)]
struct Longest {
    title: usize,
    message: usize,
}

/// A push service takes 4 KB with the links and names around them, and a character of many
/// languages takes three bytes: a longer push is refused whole.
const IN_A_PUSH: Longest = Longest {
    title: 100,
    message: 200,
};

/// All of them.
const WHOLE: Longest = Longest {
    title: usize::MAX,
    message: usize::MAX,
};

/// A push message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PushWords {
    pub(crate) title: String,
    pub(crate) body: String,
}

/// A record's kind at the start of a line.
const fn label(kind: PendingRecordKind) -> &'static str {
    match kind {
        PendingRecordKind::Incident => "Incident",
        PendingRecordKind::Alert => "Alert",
        PendingRecordKind::IncidentEpisode => "Incident Episode",
        PendingRecordKind::AlertEpisode => "Alert Episode",
    }
}

/// `sentence` about records of `kind`: every kind has its own sentence in each language.
fn about(kind: PendingRecordKind, sentence: &str) -> String {
    sentence
        .replace("{Kind}", label(kind))
        .replace("{kind}", kind.noun())
}

/// `text` in at most `longest` characters, the last of them "…" where some are left out.
fn shortened(text: &str, longest: usize) -> String {
    if text.chars().count() <= longest {
        return text.to_string();
    }
    let kept: String = text.chars().take(longest.saturating_sub(1)).collect();
    format!("{}…", kept.trim_end())
}

/// So many minutes, in words: "2 hours 5 minutes" (`describeOnCallAcknowledgementTimeout`). In
/// other languages than English no line ends between a figure and its unit.
fn duration(translator: ServerTranslator, minutes: u32) -> String {
    let language = translator.language();
    let unit = |one, other, count: u32| {
        let figure = format_number(f64::from(count), language);
        let said = translator.translate_plural(one, other, i64::from(count), &[("count", &figure)]);
        match language {
            "en" => said,
            _ => said.replace(' ', "\u{a0}"),
        }
    };
    let (hours, rest) = (minutes / 60, minutes % 60);
    let in_minutes = unit("{{count}} minute", "{{count}} minutes", rest);
    if hours == 0 {
        return in_minutes;
    }
    let in_hours = unit("{{count}} hour", "{{count}} hours", hours);
    if rest == 0 {
        return in_hours;
    }
    translator.translate_template(
        "{{hours}} {{minutes}}",
        &[("hours", &in_hours), ("minutes", &in_minutes)],
    )
}

/// `text` without the blanks between `words` and a Japanese or Chinese word beside them: these
/// languages write none. `words` are OneUptime's own, as "Someone" and "1 hour" are; a name that
/// somebody typed keeps the blanks that set it apart.
fn closed_up(text: &str, words: &str) -> String {
    let is_joined = |one: Option<char>, other: Option<char>| {
        [one, other].iter().all(|letter| {
            matches!(
                letter,
                Some('\u{3041}'..='\u{30fa}' | '\u{30fc}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}')
            )
        })
    };
    let Some((before, after)) = text.split_once(words) else {
        return text.to_string();
    };
    let (left, right) = (before.trim_end_matches(' '), after.trim_start_matches(' '));
    let is_joined_left = is_joined(left.chars().next_back(), words.chars().next());
    let is_joined_right = is_joined(words.chars().next_back(), right.chars().next());
    let before = if is_joined_left { left } else { before };
    let after = if is_joined_right { right } else { after };
    format!("{before}{words}{after}")
}

/// The kind's word as the language's label of a record with a number has it: "Vorfall".
fn word_of_kind(translator: ServerTranslator, kind: PendingRecordKind) -> String {
    const NUMBER: &str = "~#~";
    let named = ServerTranslator::plain(Some(translator.language()))
        .translate_template(&about(kind, "{Kind} {{number}}"), &[("number", NUMBER)]);
    let word = named.replace(NUMBER, " ");
    word.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The translator of a piece of `sentence` that is a sentence itself: both are in one language,
/// also where only the piece has a translation (`composedValue`). A sentence without words of its
/// own, such as "{{lead}}: {{record}}", is in every language.
fn within(translator: ServerTranslator, sentence: &str) -> ServerTranslator {
    let has_words = || {
        fill_placeholders(sentence, |_| Some(Cow::Borrowed("")))
            .chars()
            .any(char::is_alphabetic)
    };
    let is_translated = translator.has_translation(sentence) || !has_words();
    ServerTranslator::plain(is_translated.then(|| translator.language()))
}

impl AskedFor {
    /// `sentence` with who paged as its `{{pager}}`, "Someone" where nobody is named: that is a
    /// word of the sentence, which needs no marks around it where a name does.
    fn say(&self, translator: ServerTranslator, sentence: &str, values: &[(&str, &str)]) -> String {
        let filled = |pager: &str| {
            let values: Vec<_> = values.iter().copied().chain([("pager", pager)]).collect();
            translator.translate_template(sentence, &values)
        };
        let name = self.by.trim();
        if !name.is_empty() {
            return filled(name);
        }
        let someone = translator.translate_text("Someone");
        let said = filled(&someone).replace(&format!("\u{2068}{someone}\u{2069}"), &someone);
        closed_up(&said, &someone)
    }

    /// Whether they started an on-call policy, rather than paging the person themselves.
    pub(crate) fn is_policy(&self) -> bool {
        !self.policy.trim().is_empty()
    }

    /// "Alice Kim paged you", "Alice Kim started Database escalation".
    pub(crate) fn lead(&self, translator: ServerTranslator) -> String {
        let (policy, team, schedule) = (self.policy.trim(), self.team.trim(), self.schedule.trim());
        let (sentence, value) = if !policy.is_empty() {
            ("{{pager}} started {{policy}}", ("policy", policy))
        } else if !team.is_empty() {
            ("{{pager}} paged {{team}}", ("team", team))
        } else if !schedule.is_empty() {
            (
                "{{pager}} paged whoever is on call in {{schedule}}",
                ("schedule", schedule),
            )
        } else {
            ("{{pager}} paged you", ("schedule", ""))
        };
        self.say(translator, sentence, &[value])
    }

    /// Why the page reaches this person: "You're getting this because you're a member of SRE."
    pub(crate) fn why(&self, translator: ServerTranslator) -> String {
        let (policy, team, schedule) = (self.policy.trim(), self.team.trim(), self.schedule.trim());
        let level = self
            .level
            .filter(|level| *level >= 1 && !policy.is_empty())
            .map(|level| level.to_string());
        let sentence = match (level.is_some(), !team.is_empty(), !schedule.is_empty()) {
            (true, true, _) => "You're getting this because you're a member of {{team}}, on level {{level}} of {{policy}}.",
            (true, false, true) => "You're getting this because you're on call in {{schedule}}, on level {{level}} of {{policy}}.",
            (true, false, false) => "You're getting this because you're on level {{level}} of {{policy}}.",
            (false, true, _) => "You're getting this because you're a member of {{team}}.",
            (false, false, true) => "You're getting this because you're on call in {{schedule}}.",
            (false, false, false) if !policy.is_empty() => "You're getting this because {{policy}} pages you.",
            (false, false, false) => "You're getting this because {{pager}} paged you by name.",
        };
        self.say(
            translator,
            sentence,
            &[
                ("team", team),
                ("schedule", schedule),
                ("level", level.as_deref().unwrap_or_default()),
                ("policy", policy),
            ],
        )
    }

    /// What whoever paged wrote, on one line and at most 500 characters.
    pub(crate) fn message(&self) -> String {
        const LONGEST: usize = 500;
        let on_one_line = self
            .message
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        shortened(&on_one_line, LONGEST)
    }

    /// Their message, quoted as the language quotes.
    pub(crate) fn quoted_message(&self, translator: ServerTranslator) -> Option<String> {
        let message = self.message();
        (!message.is_empty())
            .then(|| translator.translate_template("“{{message}}”", &[("message", &message)]))
    }

    /// Their message in an email: "Alice Kim wrote: “Please look at the checkout.”"
    pub(crate) fn message_line(&self, translator: ServerTranslator) -> Option<String> {
        let message = self.message();
        (!message.is_empty()).then(|| {
            self.say(
                translator,
                "{{pager}} wrote: “{{message}}”",
                &[("message", &message)],
            )
        })
    }
}

impl PageWords<'_> {
    fn say(&self, sentence: &str, values: &[(&str, &str)]) -> String {
        self.translator
            .translate_template(&about(self.kind, sentence), values)
    }

    /// "Incident INC-42".
    pub(crate) fn record(&self) -> String {
        match self.number.trim() {
            "" => self.say("{Kind}", &[]),
            number => self.say("{Kind} {{number}}", &[("number", number)]),
        }
    }

    /// How bad it is, on a line of its own: "Severity: High".
    pub(crate) fn severity_line(&self) -> Option<String> {
        let severity = self.severity.trim();
        let label = self.translator.translate_text("Severity:");
        // Chinese has the space in its colon.
        let gap = if label.ends_with('：') { "" } else { " " };
        let severity = isolate_value_for_reader(self.translator.language(), severity);
        (!severity.is_empty()).then(|| format!("{label}{gap}{severity}"))
    }

    /// "Vorfall INC-42 (Hoch)", and "Kritischer Vorfall INC-42" where the severity names the
    /// kind already: for a text message in a language other than English.
    fn record_with_severity(&self, number: &str, severity: &str) -> String {
        let named = match number {
            "" => self.say("{Kind}", &[]),
            number => self.say("{Kind} {{number}}", &[("number", number)]),
        };
        if severity.is_empty() {
            return named;
        }
        let word = word_of_kind(self.translator, self.kind).to_lowercase();
        if !word.is_empty() && severity.to_lowercase().contains(&word) {
            return format!("{severity} {number}").trim_end().to_string();
        }
        format!("{named} ({severity})")
    }

    /// How long after it was acknowledged the record is still open, in the language of
    /// `sentence`.
    fn since(&self, again: PagedAgain, sentence: &str) -> String {
        duration(
            within(self.translator, sentence),
            again.after_minutes.unwrap_or_default(),
        )
    }

    /// `sentence` of a page again, with `since` as its `{{duration}}`.
    fn say_since(&self, sentence: &str, since: &str, values: &[(&str, &str)]) -> String {
        let since_then = [("duration", since)];
        let values: Vec<_> = values.iter().copied().chain(since_then).collect();
        closed_up(&self.say(sentence, &values), since)
    }

    /// The title of a page about a record that nobody resolved yet.
    fn still_not_resolved(&self, title: &str) -> String {
        let sentence = if self.number.trim().is_empty() {
            "{Kind} still not resolved: {{title}}"
        } else {
            "{Kind} {{number}} still not resolved: {{title}}"
        };
        self.say(sentence, &[("number", self.number), ("title", title)])
    }

    /// The subject of its email.
    pub(crate) fn email_subject(&self) -> String {
        const WITH_NEWS: &str = "ACTION REQUIRED: {{what}} - {{title}}";
        if let Some(news) = self.news(within(self.translator, WITH_NEWS)) {
            return self
                .translator
                .translate_template(WITH_NEWS, &[("what", &news), ("title", self.title.trim())]);
        }
        let lead_in = |sentence: &str| {
            self.asked_for
                .map(|asked| asked.lead(within(self.translator, sentence)))
                .unwrap_or_default()
        };
        let is_still_open = self.again.is_some() || self.is_of_open_record();
        let sentence = match (self.is_observer, self.asked_for, is_still_open) {
            (true, Some(_), _) => "FYI (observer): {{lead}} about {{record}} - {{title}}",
            (true, None, _) => "FYI (observer): {{record}} - {{title}}",
            (false, _, true) => {
                return self.say(
                    "ACTION REQUIRED: {Kind} {{number}} still not resolved - {{title}}",
                    &[("number", self.number), ("title", self.title)],
                )
            }
            (false, Some(asked), false) if asked.is_policy() => {
                "ACTION REQUIRED: {{lead}} for {{record}} - {{title}}"
            }
            (false, Some(_), false) => "ACTION REQUIRED: {{lead}} about {{record}} - {{title}}",
            (false, None, false) => {
                return self.say(
                    "ACTION REQUIRED: {Kind} {{number}} created - {{title}}",
                    &[("number", self.number), ("title", self.title)],
                )
            }
        };
        self.translator.translate_template(
            sentence,
            &[
                ("lead", &lead_in(sentence)),
                ("record", &self.record()),
                ("title", self.title.trim()),
            ],
        )
    }

    /// Its push message. How bad it is comes first in the body: of a long one, a phone shows only
    /// the start.
    pub(crate) fn push(&self) -> PushWords {
        let said = self.announcement(IN_A_PUSH);
        PushWords {
            body: match self.severity_line() {
                Some(severity) => format!("{severity}\n{}", said.body),
                None => said.body,
            },
            title: said.title,
        }
    }

    /// What the service of a custom channel is told, in English whoever is paged: their push
    /// message, with the whole title. How bad it is has a field of its own there.
    pub(crate) fn custom_channel(&self) -> PushWords {
        let in_english = PageWords {
            translator: ServerTranslator::plain(None),
            ..self.clone()
        };
        in_english.announcement(WHOLE)
    }

    /// What happened, and since when the record is open, for one that is not new.
    fn announcement(&self, longest: Longest) -> PushWords {
        let said = self.what_happened_in_short(longest);
        match self.open_since_line() {
            Some(since) => PushWords {
                body: self.in_one_line(&since, &said.body),
                ..said
            },
            None => said,
        }
    }

    fn what_happened_in_short(&self, longest: Longest) -> PushWords {
        let (record, project) = (self.record(), self.project.trim());
        let title = &shortened(self.title.trim(), longest.title);
        if self.is_observer {
            let body = about(
                self.kind,
                if project.is_empty() {
                    "{{lead}}: the people responding stay on this {kind}. Tap to view."
                } else {
                    "{{lead}}, in {{project}}: the people responding stay on this {kind}. Tap to view."
                },
            );
            let lead = self.observer_lead(within(self.translator, &body));
            return PushWords {
                title: self.translator.translate_template(
                    "FYI: {{record}}: {{title}}",
                    &[("record", &record), ("title", title)],
                ),
                body: self
                    .translator
                    .translate_template(&body, &[("lead", &lead), ("project", project)]),
            };
        }
        if let Some(asked) = self.asked_for {
            return self.announcement_asked_for(asked, &record, title, longest);
        }
        if self.is_of_open_record() {
            return self.announcement_of_open_record(title);
        }
        let identifier = match self.number.trim() {
            "" => title.clone(),
            number => format!("{number} ({title})"),
        };
        let Some(again) = self.again else {
            let sentence = if self.number.trim().is_empty() {
                "New {Kind}: {{title}}"
            } else {
                "New {Kind} {{number}}: {{title}}"
            };
            return PushWords {
                title: self.say(sentence, &[("number", self.number), ("title", title)]),
                body: self.say(
                    "A new {kind} has been created: {{identifier}} in {{project}}. Click to view details.",
                    &[("identifier", &identifier), ("project", project)],
                ),
            };
        };
        let body = if again.after_minutes.is_some() {
            "{Kind} {{identifier}} in {{project}} is still not resolved {{duration}} after it was acknowledged. Click to view details."
        } else {
            "{Kind} {{identifier}} in {{project}} is still not resolved after it was acknowledged. Click to view details."
        };
        let since = self.since(again, &about(self.kind, body));
        PushWords {
            title: self.still_not_resolved(title),
            body: self.say_since(
                body,
                &since,
                &[("identifier", &identifier), ("project", project)],
            ),
        }
    }

    fn announcement_of_open_record(&self, title: &str) -> PushWords {
        const WITH_NEWS: &str = "{{lead}}: {{record}}";
        let t = self.translator;
        PushWords {
            title: match self.news(within(t, WITH_NEWS)) {
                Some(news) => {
                    t.translate_template(WITH_NEWS, &[("lead", &news), ("record", title)])
                }
                None => self.still_not_resolved(title),
            },
            body: t.translate_template(
                "{{text}} Click to view details.",
                &[("text", &self.title_in_project(title))],
            ),
        }
    }

    /// "Checkout is down, in Acme."
    fn title_in_project(&self, title: &str) -> String {
        match self.project.trim() {
            "" => self
                .translator
                .translate_template("{{title}}.", &[("title", title)]),
            project => self.translator.translate_template(
                "{{title}}, in {{project}}.",
                &[("title", title), ("project", project)],
            ),
        }
    }

    fn announcement_asked_for(
        &self,
        asked: &AskedFor,
        record: &str,
        title: &str,
        longest: Longest,
    ) -> PushWords {
        let t = self.translator;
        let what = self.title_in_project(title);
        let message = shortened(&asked.message(), longest.message);
        let text = if message.is_empty() {
            what
        } else {
            t.translate_template(
                "{{what}} “{{message}}”",
                &[("what", &what), ("message", &message)],
            )
        };
        let sentence = "{{lead}}: {{record}}";
        PushWords {
            title: t.translate_template(
                sentence,
                &[
                    ("lead", &asked.lead(within(t, sentence))),
                    ("record", record),
                ],
            ),
            body: t.translate_template("{{text}} Click to view details.", &[("text", &text)]),
        }
    }

    /// "You're paged as an observer", "Alice Kim paged SRE as observers".
    fn observer_lead(&self, translator: ServerTranslator) -> String {
        let Some(asked) = self.asked_for else {
            return translator.translate_text("You're paged as an observer");
        };
        let (team, schedule) = (asked.team.trim(), asked.schedule.trim());
        let sentence = match (team, schedule) {
            ("", "") => "{{pager}} paged you as an observer",
            ("", _) => "{{pager}} paged whoever is on call in {{schedule}} as an observer",
            _ => "{{pager}} paged {{team}} as observers",
        };
        asked.say(
            translator,
            sentence,
            &[("team", team), ("schedule", schedule)],
        )
    }

    /// The first line of its chat message.
    pub(crate) fn chat_headline(&self) -> String {
        if let Some(news) = self.news(self.translator) {
            return news;
        }
        if self.again.is_some() || self.is_of_open_record() {
            // "Incident episode": of the two words only the first is a name here.
            let kind = match self.kind {
                PendingRecordKind::Incident => "Incident",
                PendingRecordKind::Alert => "Alert",
                PendingRecordKind::IncidentEpisode => "Incident episode",
                PendingRecordKind::AlertEpisode => "Alert episode",
            };
            return self
                .translator
                .translate_text(&format!("{kind} still not resolved"));
        }
        if self.is_observer {
            return self.observer_lead(self.translator);
        }
        match self.asked_for {
            Some(asked) => asked.lead(self.translator),
            None => self.say("New {kind} assigned to you", &[]),
        }
    }

    /// Why its chat message reaches the person.
    pub(crate) fn chat_why(&self) -> String {
        let t = self.translator;
        if let Some(again) = self.again {
            let sentence = if again.after_minutes.is_some() {
                "You're getting this because it is still not resolved {{duration}} after it was acknowledged."
            } else {
                "You're getting this because it is still not resolved after it was acknowledged."
            };
            return self.say_since(sentence, &self.since(again, sentence), &[]);
        }
        let why = self.asked_for.map(|asked| asked.why(t));
        if !self.is_observer {
            return why.unwrap_or_else(|| {
                t.translate_text("You're getting this because you're on call.")
            });
        }
        let notice = self.observer_notice();
        match why {
            Some(why) => t.translate_template(
                "{{first}} {{second}}",
                &[("first", &why), ("second", &notice)],
            ),
            None => notice,
        }
    }

    /// What an observer's page asks of them, and what answering it does.
    pub(crate) fn observer_notice(&self) -> String {
        self.say("You're paged as an observer, to keep you informed: the people responding stay on this {kind}. Acknowledging this page only says you've seen it. It does not acknowledge the {kind}.", &[])
    }

    /// The link of its chat message to the record.
    pub(crate) fn view(&self) -> String {
        let view = self.say("View {kind} in OneUptime", &[]);
        installation_brand().text(&view).into_owned()
    }

    /// The first line of the email of a page that somebody asked for: who paged whom about what,
    /// and why this person.
    pub(crate) fn asked_for_line(&self) -> Option<String> {
        let asked = self.asked_for?;
        let t = self.translator;
        let project = self.project.trim();
        let sentence = match (asked.is_policy(), project.is_empty()) {
            (true, false) => "{{lead}} for {{record}} in the project {{project}}.".to_string(),
            (true, true) => "{{lead}} for {{record}}.".to_string(),
            (false, false) => about(
                self.kind,
                "{{lead}} about this {kind} in the project {{project}}.",
            ),
            (false, true) => about(self.kind, "{{lead}} about this {kind}."),
        };
        let first = t.translate_template(
            &sentence,
            &[
                ("lead", &asked.lead(within(t, &sentence))),
                ("record", &self.record()),
                ("project", project),
            ],
        );
        let (team, schedule) = (asked.team.trim(), asked.schedule.trim());
        let second = if asked.is_policy() {
            asked.why(t)
        } else if !team.is_empty() {
            t.translate_template("You're a member of {{team}}.", &[("team", team)])
        } else if !schedule.is_empty() {
            t.translate_template("You're on call in {{schedule}}.", &[("schedule", schedule)])
        } else {
            return Some(first);
        };
        Some(t.translate_template(
            "{{first}} {{second}}",
            &[("first", &first), ("second", &second)],
        ))
    }

    /// The first line of the email of a page again.
    pub(crate) fn again_line(&self) -> Option<String> {
        let again = self.again?;
        let project = self.project.trim();
        let sentence = match (project.is_empty(), again.after_minutes.is_some()) {
            (false, true) => "This {kind} in the project {{project}} is still not resolved {{duration}} after it was acknowledged.",
            (false, false) => "This {kind} in the project {{project}} is still not resolved after it was acknowledged.",
            (true, true) => "This {kind} is still not resolved {{duration}} after it was acknowledged.",
            (true, false) => "This {kind} is still not resolved after it was acknowledged.",
        };
        let since = self.since(again, &about(self.kind, sentence));
        Some(self.say_since(sentence, &since, &[("project", project)]))
    }
}

#[cfg(test)]
mod tests;
