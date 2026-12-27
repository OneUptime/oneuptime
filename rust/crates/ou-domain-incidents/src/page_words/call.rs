//! What the call of a page says (`Utils/Call/OnCallPageCall.ts`): who calls, what happened and to
//! which record, which key does what, then the title, or what the project wants said in its place
//! (its Call Message). Whoever was still asleep hears the most of it once more.

use super::sms::severity_and_kind;
use super::{about, duration, within, AskedFor, PageWords};
use ou_i18n::{ServerTranslator, DEFAULT_LANGUAGE};
use ou_notifications::voice_sms::CallSentence;
use std::cell::Cell;
use std::iter;
use unicode_normalization::char::is_combining_mark;

/// The most characters of a title, or of a value in a Call Message, that a call says.
const LONGEST_VALUE: usize = 100;
/// The most characters of a Call Message that a call says.
const LONGEST_MESSAGE: usize = 150;

/// What a project wants said in place of a title, and what of the record it can name beside the
/// title and the number: everything as the project calls it, whatever language the call is in.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CallMessage<'a> {
    /// As the project wrote it: "{{severity}} on {{resourcesAffected}}." Empty for none.
    pub(crate) template: &'a str,
    pub(crate) severity: &'a str,
    pub(crate) state: &'a str,
    pub(crate) resources: &'a str,
    /// Without its Markdown.
    pub(crate) description: &'a str,
}

/// All that a call says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PageCall {
    pub(crate) sentences: Vec<CallSentence>,
    /// Which key does what.
    pub(crate) question: String,
    /// Said when no key was pressed.
    pub(crate) no_key: String,
    /// Said to a key that does nothing, when the question is not asked again.
    pub(crate) wrong_key: String,
    /// Said when the page was acknowledged, or marked as heard.
    pub(crate) answered: String,
    /// Said when 3 resolved the record, on a call that takes this key.
    pub(crate) resolved: Option<String>,
}

/// Whether a Call Message names the value `name` of a record.
pub(crate) fn names_value(template: &str, name: &str) -> bool {
    let is_named = Cell::new(false);
    filled(template, &|named| {
        is_named.set(is_named.get() || named.trim() == name);
        Some(String::new())
    });
    is_named.get()
}

/// Whether `text` ends a sentence, in any of the languages.
fn ends_a_sentence(text: &str) -> bool {
    text.ends_with(['.', '!', '?', '…', '。', '！', '？', '।', '؟'])
}

/// `text` as a sentence of `language`.
pub(super) fn as_sentence(text: &str, language: &str) -> String {
    if text.is_empty() || ends_a_sentence(text) {
        return text.to_string();
    }
    let end = match language.split('-').next().unwrap_or_default() {
        "ja" | "zh" => "。",
        "hi" => "।",
        _ => ".",
    };
    format!("{text}{end}")
}

/// Whether a voice says anything of `text`.
fn has_words(text: &str) -> bool {
    text.chars().any(char::is_alphanumeric)
}

/// Whether `c` is part of the character before it: an accent, or a part of an emoji.
fn is_part_of_the_one_before(before: Option<char>, c: char) -> bool {
    before == Some('\u{200d}')
        || is_combining_mark(c)
        || matches!(
            c,
            '\u{200c}' | '\u{200d}' | '\u{fe0e}' | '\u{fe0f}' | '\u{1f3fb}'..='\u{1f3ff}'
        )
}

/// The marks a cut text does not end with, as "Checkout is down (…" would.
const OPENS_OR_GOES_ON: &str = " .,;:-–—([{/\"'“‘";

/// Whether `c` is of a script that is written without spaces, where a text may be cut anywhere.
fn is_written_without_spaces(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}')
}

/// `text` on one line, and cut to `longest` characters with "…" as the last where it has more:
/// after a word, when that leaves at least half of them.
fn cut_for_speech(text: &str, longest: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    // Where each character that a reader counts begins.
    let mut begins = Vec::new();
    let mut before = None;
    for (at, c) in line.char_indices() {
        if !is_part_of_the_one_before(before, c) {
            begins.push(at);
        }
        before = Some(c);
    }
    if begins.len() <= longest {
        return line;
    }
    let room = begins[longest.saturating_sub(1)];
    let ends_a_word = |(at, c): (usize, char)| {
        let end = at + c.len_utf8();
        let is_end = is_written_without_spaces(c) || line[end..].starts_with(' ');
        (is_end && c != ' ').then_some(end)
    };
    let mut words = line[..room].char_indices().filter_map(ends_a_word);
    let last_word_ends = words.next_back().filter(|end| end * 2 >= room);
    let end = last_word_ends.unwrap_or(room);
    let kept = line[..end].trim_end_matches(|mark: char| OPENS_OR_GOES_ON.contains(mark));
    format!("{kept}…")
}

/// The sentences of a Call Message, and whether each is the last of its line.
fn sentences_of(template: &str) -> Vec<(&str, bool)> {
    let mut sentences = Vec::new();
    for line in template.split(['\r', '\n']) {
        let mut begin = 0;
        let mut of_line = Vec::new();
        for (at, c) in line.char_indices() {
            let end = at + c.len_utf8();
            let is_before_a_space = || line[end..].chars().next().is_none_or(char::is_whitespace);
            if matches!(c, '。' | '！' | '？' | '।' | '؟')
                || (matches!(c, '.' | '!' | '?' | '…') && is_before_a_space())
            {
                of_line.push(&line[begin..end]);
                begin = end;
            }
        }
        of_line.push(&line[begin..]);
        of_line.retain(|sentence| !sentence.trim().is_empty());
        let last = of_line.len();
        let of_line = of_line.into_iter().enumerate();
        sentences.extend(of_line.map(|(at, sentence)| (sentence, at + 1 == last)));
    }
    sentences
}

/// `text` with the value of each `{{name}}` in it; `None` when one has no value.
fn filled(text: &str, value: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let mut said = String::new();
    let mut rest = text;
    while let Some(open) = rest.find("{{") {
        let after = &rest[open + 2..];
        let close = after.find("}}");
        let Some(close) = close.filter(|close| !after[..*close].contains(['{', '}'])) else {
            said.push_str(&rest[..open + 2]);
            rest = after;
            continue;
        };
        said.push_str(&rest[..open]);
        said.push_str(&value(&after[..close])?);
        rest = &after[close + 2..];
    }
    said.push_str(rest);
    Some(said)
}

/// `value` without the addresses in it, which a voice would read out letter by letter.
fn without_addresses(value: &str) -> String {
    let words = value.split_whitespace().map(|word| {
        let lower = word.to_ascii_lowercase();
        let begins = ["http://", "https://", "www."]
            .iter()
            .filter_map(|start| lower.find(start));
        let is_in_a_word = |at: &usize| lower[..*at].ends_with(char::is_alphanumeric);
        let address = begins.filter(|at| !is_in_a_word(at)).min();
        &word[..address.unwrap_or(word.len())]
    });
    words.collect::<Vec<_>>().join(" ")
}

/// `text` as somebody would have written it who knew its values: no space before a mark, one mark
/// at the end of a sentence, and none at the beginning.
fn tidy(text: &str) -> String {
    const OF_OTHER_SCRIPTS: [char; 9] = ['。', '！', '？', '、', '，', '；', '：', '।', '؟'];
    const MARKS: [char; 7] = [',', '.', ';', ':', '!', '?', '…'];
    let mut tidied = String::new();
    for word in text.replace(['{', '}'], " ").split_whitespace() {
        let letters = word.trim_end_matches(MARKS);
        if !(tidied.is_empty() || letters.is_empty() || word.starts_with(OF_OTHER_SCRIPTS)) {
            tidied.push(' ');
        }
        tidied.push_str(letters);
        for mark in word[letters.len()..].chars() {
            // "Disk full.." where the value ended the sentence already.
            if mark == '.' && ends_a_sentence(&tidied) {
                continue;
            }
            if matches!(mark, '.' | '!' | '?' | '…') && tidied.ends_with(',') {
                tidied.pop();
            }
            tidied.push(mark);
        }
    }
    let begins_with_words = tidied.trim_start_matches(MARKS).trim_start();
    begins_with_words.to_string()
}

/// "This is a call from Acme Prod.": what every call begins with.
pub(super) fn who_calls(project: &str, translator: ServerTranslator) -> String {
    let project = match project.trim() {
        "" => "OneUptime",
        project => project,
    };
    let said =
        translator.translate_template("This is a call from {{project}}.", &[("project", project)]);
    // "Acme Inc." ends the sentence already.
    match said.strip_suffix('.') {
        Some(ended) if ends_a_sentence(ended) => ended.to_string(),
        _ => said,
    }
}

impl CallMessage<'_> {
    /// What a call says of the record of `page`; empty when the project has no Call Message, or
    /// one that says nothing here. A sentence that names what the record does not have is left out.
    fn about(&self, page: &PageWords<'_>) -> String {
        let value = |name: &str| {
            let value = match name.trim() {
                "title" => page.title,
                "number" => page.number,
                "severity" => self.severity,
                "state" => self.state,
                "resourcesAffected" => self.resources,
                "description" => self.description,
                _ => "",
            };
            let spoken = without_addresses(value).replace(['{', '}'], " ");
            let spoken = cut_for_speech(&spoken, LONGEST_VALUE);
            has_words(&spoken).then_some(spoken)
        };
        let mut message = String::new();
        let mut is_after_a_line = false;
        for (sentence, ends_a_line) in sentences_of(self.template) {
            let said = filled(sentence, &value).map(|said| tidy(&said));
            let Some(said) = said.filter(|said| has_words(said)) else {
                continue;
            };
            // A voice pauses after a line as after a sentence.
            if is_after_a_line && !ends_a_sentence(&message) {
                message.push('.');
            }
            if !message.is_empty() && !message.ends_with(['。', '！', '？']) {
                message.push(' ');
            }
            message.push_str(&said);
            is_after_a_line = ends_a_line;
        }
        cut_for_speech(&message, LONGEST_MESSAGE)
    }
}

impl PageWords<'_> {
    /// What the call of this page says. Every part of it ends as a sentence, a title and what
    /// somebody wrote too: some providers are given all of them as one text.
    pub(crate) fn call(&self, own: &CallMessage<'_>) -> PageCall {
        let language = self.translator.language();
        let mut sentences = vec![CallSentence {
            text: who_calls(self.project, self.translator),
            ..CallSentence::default()
        }];
        sentences.extend(self.what_happened());
        if self.is_observer {
            let notice = "You are kept informed: the people responding stay on this {kind}.";
            sentences.push(CallSentence {
                text: self.say(notice, &[]),
                ..CallSentence::default()
            });
        }
        let number = self.number.trim();
        let message = own.about(self);
        let has_number = !number.is_empty() && message.contains(number);
        let details = if message.is_empty() {
            cut_for_speech(self.title, LONGEST_VALUE)
        } else {
            message
        };
        if !details.is_empty() {
            sentences.push(CallSentence {
                text: as_sentence(&details, language),
                record_number: has_number.then(|| number.to_string()),
                is_after_question: true,
                is_repeated: true,
            });
        }
        let asked = self.asked_for.map(|asked| (asked, asked.message()));
        if let Some((asked, wrote)) = asked.filter(|(_, wrote)| !wrote.is_empty()) {
            let says = asked.say(
                self.translator,
                "{{pager}} says: {{message}}",
                &[("message", &wrote)],
            );
            sentences.push(CallSentence {
                text: as_sentence(&says, language),
                is_after_question: true,
                ..CallSentence::default()
            });
        }
        let [question, no_key, wrong_key, answered] = if self.is_observer {
            [
                "To say you have heard this, press {{key}}. This does not acknowledge the {kind}.",
                "You did not press a key, so this page is not marked as heard. Good bye.",
                "That key does nothing, so this page is not marked as heard. Good bye.",
                "Thank you. The page is marked as heard. Good bye",
            ]
        } else {
            [
                "Press {{acknowledgeKey}} to acknowledge, or {{escalateKey}} to escalate.",
                "You did not press a key, so this {kind} is not acknowledged. Good bye.",
                "That key does nothing, so this {kind} is not acknowledged. Good bye.",
                "You have acknowledged this {kind}. Good bye",
            ]
        };
        PageCall {
            sentences,
            question: self.say(
                question,
                &[("key", "1"), ("acknowledgeKey", "1"), ("escalateKey", "2")],
            ),
            no_key: self.say(no_key, &[]),
            wrong_key: self.say(wrong_key, &[]),
            answered: self.say(answered, &[]),
            resolved: None,
        }
    }

    /// `call`, on which 3 resolves the record. An observer only says that they heard it.
    pub(crate) fn with_resolve_key(&self, call: PageCall) -> PageCall {
        if self.is_observer {
            return call;
        }
        let question = "Press {{acknowledgeKey}} to acknowledge, {{escalateKey}} to escalate, or {{resolveKey}} to resolve.";
        let keys = [
            ("acknowledgeKey", "1"),
            ("escalateKey", "2"),
            ("resolveKey", "3"),
        ];
        PageCall {
            question: self.say(question, &keys),
            resolved: Some(self.say("It is resolved. Good bye.", &[])),
            ..call
        }
    }

    /// What happened, and since when the record is open, for one that is not new.
    fn what_happened(&self) -> Vec<CallSentence> {
        let mut sentences = if self.is_of_open_record() {
            self.what_is_so_of_open_record()
        } else {
            self.what_happened_to_record()
        };
        let since = self.open_since_spoken();
        sentences.extend(since.map(|since| self.sentence(&since, false)));
        sentences
    }

    /// `text` as a sentence of what happened, which the call says again at its end.
    /// `names_the_record` says whether the record's number is in it.
    fn sentence(&self, text: &str, names_the_record: bool) -> CallSentence {
        let number = self.number.trim();
        CallSentence {
            text: as_sentence(text, self.translator.language()),
            record_number: (names_the_record && !number.is_empty()).then(|| number.to_string()),
            is_repeated: true,
            ..CallSentence::default()
        }
    }

    /// "Incident Episode #7 was reopened. Severity: Critical.", and of a record that nothing is new
    /// about "Critical incident INC-42 is still not resolved."
    fn what_is_so_of_open_record(&self) -> Vec<CallSentence> {
        if let Some(news) = self.news(self.translator) {
            let severity = self.severity_line();
            let severity = severity.filter(|_| !self.has_severity_in_news());
            return iter::once(self.sentence(&news, true))
                .chain(severity.map(|severity| self.sentence(&severity, false)))
                .collect();
        }
        let (number, severity) = (self.number.trim(), self.severity.trim());
        let record = if self.translator.language() == DEFAULT_LANGUAGE {
            format!("{} {number}", severity_and_kind(severity, self.kind))
        } else {
            self.record_with_severity(number, severity)
        };
        let is_open = self.translator.translate_template(
            "{{record}} is still not resolved",
            &[("record", record.trim_end())],
        );
        vec![self.sentence(&is_open, true)]
    }

    /// What happened, and to which record: one sentence in English, two in any other language.
    fn what_happened_to_record(&self) -> Vec<CallSentence> {
        let (number, severity) = (self.number.trim(), self.severity.trim());
        if self.translator.language() != DEFAULT_LANGUAGE {
            let mut sentences = vec![self.sentence(&self.lead_of_call(), false)];
            if !(number.is_empty() && severity.is_empty()) {
                let record = self.record_with_severity(number, severity);
                sentences.push(self.sentence(&record, true));
            }
            return sentences;
        }
        let kind = match severity {
            "" => self.kind.noun().to_string(),
            severity => severity_and_kind(severity, self.kind),
        };
        let is_of_its_own = self.again.is_some() || self.asked_for.is_some() || self.is_observer;
        let text = if is_of_its_own {
            let lead = self.lead_of_call();
            let lead = lead.strip_suffix('.').unwrap_or(&lead);
            match (severity, number) {
                ("", "") => lead.to_string(),
                (_, "") => format!("{lead}: {kind}"),
                _ => format!(
                    "{lead}: {} {number}",
                    severity_and_kind(severity, self.kind)
                ),
            }
        } else if number.is_empty() {
            format!("A new {kind} has been created")
        } else {
            format!("A new {kind} has been created: {number}")
        };
        vec![self.sentence(&text, true)]
    }

    /// What happened, without which record it is.
    fn lead_of_call(&self) -> String {
        if let Some(again) = self.again.filter(|_| !self.is_observer) {
            let sentence = self.with_article(if again.after_minutes.is_some() {
                "{A kind} is still not resolved {{duration}} after it was acknowledged."
            } else {
                "{A kind} is still not resolved after it was acknowledged."
            });
            let since = duration(
                within(self.translator, &sentence),
                again.after_minutes.unwrap_or_default(),
            );
            return self.say_since(&sentence, &since, &[]);
        }
        match self.asked_for {
            Some(asked) => self.asked_for_by(asked),
            None if self.is_observer => self
                .translator
                .translate_text(&self.with_article("You are paged as an observer about {a kind}.")),
            None => self.say("A new {kind} has been created.", &[]),
        }
    }

    fn asked_for_by(&self, asked: &AskedFor) -> String {
        let policy = asked.policy.trim();
        let (team, schedule) = (asked.team.trim(), asked.schedule.trim());
        let (sentence, of_an_observer) = if !policy.is_empty() {
            (
                "{{pager}} started the on-call policy {{policy}} for {a kind}.",
                "{{pager}} started the on-call policy {{policy}} for {a kind}, as an observer.",
            )
        } else if !team.is_empty() {
            (
                "{{pager}} paged {{team}} about {a kind}.",
                "{{pager}} paged {{team}} about {a kind}, as observers.",
            )
        } else if !schedule.is_empty() {
            (
                "{{pager}} paged whoever is on call in {{schedule}} about {a kind}.",
                "{{pager}} paged whoever is on call in {{schedule}} about {a kind}, as an observer.",
            )
        } else {
            (
                "{{pager}} paged you about {a kind}.",
                "{{pager}} paged you about {a kind}, as an observer.",
            )
        };
        let sentence = if self.is_observer {
            of_an_observer
        } else {
            sentence
        };
        asked.say(
            self.translator,
            &self.with_article(sentence),
            &[("policy", policy), ("team", team), ("schedule", schedule)],
        )
    }

    /// `sentence` about "an incident": every kind has its own sentence in each language.
    fn with_article(&self, sentence: &str) -> String {
        let noun = self.kind.noun();
        about(self.kind, sentence)
            .replace("{A kind}", &format!("An {noun}"))
            .replace("{a kind}", &format!("an {noun}"))
    }
}
