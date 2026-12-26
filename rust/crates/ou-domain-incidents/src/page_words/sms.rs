//! The text message of a page: in one part where that is possible, since each part is paid for
//! and may come alone, and always with its link whole (`Utils/Sms/OnCallPageSms.ts`).

use super::PageWords;
use crate::policy_runs::execute_pending::PendingRecordKind;
use ou_i18n::DEFAULT_LANGUAGE;
use ou_notifications::telephony_config::{
    count_sms_segments, is_gsm7_outside_links, to_gsm7_message, to_ucs2_text,
};
use ou_notifications::{installation_brand, InstallationBrand};
use unicode_normalization::char::is_combining_mark;

const PRODUCT: &str = "OneUptime";
/// A title is not cut to fewer characters: the text takes one more part instead.
const FEWEST_TITLE_CHARACTERS: usize = 20;
/// In how many parts a text may go out before its title is cut to the fewest characters.
const MOST_PARTS: u32 = 10;
/// How many characters more a cut gives up to end after a word.
const BACK_TO_A_WORD: usize = 10;
/// Three full stops: the text messages' alphabet has no "…".
const CUT: &str = "...";

/// What a text is put together from: each value on one line, in characters that cost little.
struct Parts<'a> {
    page: &'a PageWords<'a>,
    /// Whether the language's words are written in the text messages' alphabet, as those of
    /// Latin scripts are but for a few letters.
    in_gsm7: bool,
    severity: String,
    number: String,
    project: String,
    title: Vec<char>,
    /// Who paged whom, for a page that somebody asked for.
    lead: String,
    link: &'a str,
    /// The text is written as it is sent: with the installation's own name in it.
    brand: InstallationBrand,
}

fn on_one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `text` as it is written into a text message.
fn written(text: &str, in_gsm7: bool) -> String {
    on_one_line(&if in_gsm7 {
        to_gsm7_message(text)
    } else {
        to_ucs2_text(text)
    })
}

/// "Critical incident": the severity and the kind of record, which is not said twice where the
/// severity's name ends with it ("Critical Incident").
pub(super) fn severity_and_kind(severity: &str, kind: PendingRecordKind) -> String {
    let noun = kind.noun();
    if severity.is_empty() {
        let mut letters = noun.chars();
        return letters
            .next()
            .map(|first| first.to_uppercase().chain(letters).collect())
            .unwrap_or_default();
    }
    let last_word: String = severity
        .rsplit(' ')
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_alphabetic())
        .collect::<String>()
        .to_lowercase();
    match noun.split_once(' ') {
        None if last_word == noun => severity.to_string(),
        Some((first, rest)) if last_word == first => format!("{severity} {rest}"),
        _ => format!("{severity} {noun}"),
    }
}

/// A sentence that ends already gets no full stop.
fn ended(sentence: &str) -> bool {
    sentence.ends_with([
        '.', '!', '?', '。', '｡', '．', '！', '？', '︒', '।', '॥', '؟', '۔',
    ])
}

impl Parts<'_> {
    fn is_english(&self) -> bool {
        self.page.translator.language() == DEFAULT_LANGUAGE
    }

    fn words(&self, text: &str) -> String {
        written(text, self.in_gsm7)
    }

    /// The text with `title` of the record's title, and with the project or without.
    fn with(&self, title: &str, is_cut: bool, with_project: bool) -> String {
        let project = if with_project { &self.project } else { "" };
        let mut sentence = if self.is_english() {
            self.english_head(project)
        } else {
            self.head(project)
        };
        if !title.is_empty() {
            sentence.push_str(": ");
            sentence.push_str(title);
        }
        if is_cut {
            sentence.push_str(CUT);
        } else if !ended(&sentence) {
            sentence.push('.');
        }
        let action = self
            .page
            .translator
            .translate_text(if self.page.is_observer {
                "Mark seen:"
            } else {
                "Ack or escalate:"
            });
        let text = format!("{sentence} {} {}", self.words(&action), self.link);
        self.brand.text(&text).into_owned()
    }

    fn english_head(&self, project: &str) -> String {
        let what = severity_and_kind(&self.severity, self.page.kind);
        let mut head = if !self.lead.is_empty() {
            let about = if self.is_policy_lead() {
                "for"
            } else {
                "about"
            };
            format!("{PRODUCT}: {} {about} {what}", self.lead)
        } else if self.page.is_observer {
            format!("{PRODUCT} FYI (observer): {what}")
        } else {
            format!("{PRODUCT}: {what}")
        };
        if !self.number.is_empty() {
            head.push(' ');
            head.push_str(&self.number);
        }
        if !project.is_empty() {
            head.push_str(" in ");
            head.push_str(project);
        }
        if self.page.again.is_some() {
            head.push_str(" is still not resolved");
        }
        head
    }

    fn is_policy_lead(&self) -> bool {
        !self.page.is_observer && self.page.asked_for.is_some_and(|asked| asked.is_policy())
    }

    /// The same in another language, by its own sentences.
    fn head(&self, project: &str) -> String {
        let t = self.page.translator;
        let record = self.words(&self.page.record_with_severity(&self.number, &self.severity));
        let sentence = match (
            !self.lead.is_empty(),
            self.page.again.is_some(),
            !project.is_empty(),
        ) {
            (true, _, true) if self.is_policy_lead() => "{{lead}} for {{record}} in {{project}}",
            (true, _, false) if self.is_policy_lead() => "{{lead}} for {{record}}",
            (true, _, true) => "{{lead}} about {{record}} in {{project}}",
            (true, _, false) => "{{lead}} about {{record}}",
            (false, true, true) => "{{record}} in {{project}} is still not resolved",
            (false, true, false) => "{{record}} is still not resolved",
            (false, false, true) => "{{record}} in {{project}}",
            (false, false, false) => "",
        };
        let head = if sentence.is_empty() {
            record
        } else {
            self.words(&t.translate_template(
                sentence,
                &[
                    ("lead", &self.lead),
                    ("record", &record),
                    ("project", project),
                ],
            ))
        };
        if self.page.is_observer && self.lead.is_empty() {
            let lead = self.words(&t.translate_text("FYI (observer)"));
            return format!("{PRODUCT} {lead}: {head}");
        }
        format!("{PRODUCT}: {head}")
    }

    /// The first `count` characters of the title, none of them without the marks it carries.
    fn whole(&self, count: usize) -> usize {
        let mut end = count.min(self.title.len());
        while end > 0 && end < self.title.len() && is_combining_mark(self.title[end]) {
            end -= 1;
        }
        while end > 0 && matches!(self.title[end - 1], '\u{200c}' | '\u{200d}') {
            end -= 1;
        }
        end
    }

    /// Where the title is cut to read well, with at most `count` characters: after a word, and
    /// not after a comma or an opening bracket. None when too little of it would be left.
    fn readable(&self, count: usize) -> Option<usize> {
        let mut end = self.whole(count);
        let is_in_a_word = end > 0
            && end < self.title.len()
            && self.title[end] != ' '
            && self.title[end - 1] != ' ';
        if is_in_a_word {
            let least = FEWEST_TITLE_CHARACTERS.max(end.saturating_sub(BACK_TO_A_WORD));
            if let Some(space) = (least..end).rev().find(|at| self.title[*at] == ' ') {
                end = space;
            }
        }
        while end > 0 && " ,;:-.([/".contains(self.title[end - 1]) {
            end -= 1;
        }
        (end >= FEWEST_TITLE_CHARACTERS).then_some(end)
    }

    fn cut(&self, characters: usize) -> String {
        self.title[..characters].iter().collect()
    }
}

/// The text message of `page`: all of it when it fits into as many parts as a text without its
/// project, or with its title cut, would take, else the one that takes the fewest.
pub(crate) fn text_message(page: &PageWords<'_>, link: &str) -> String {
    let action = page.translator.translate_text(if page.is_observer {
        "Mark seen:"
    } else {
        "Ack or escalate:"
    });
    let in_gsm7 = page.translator.language() == DEFAULT_LANGUAGE || is_gsm7_outside_links(&action);
    let lead = match page.asked_for {
        Some(_) if page.is_observer => page.observer_lead(page.translator),
        Some(asked) => asked.lead(page.translator),
        None => String::new(),
    };
    let parts = Parts {
        page,
        in_gsm7,
        severity: written(page.severity, in_gsm7),
        number: written(page.number, in_gsm7),
        project: written(page.project, in_gsm7),
        title: written(page.title, in_gsm7).chars().collect(),
        lead: written(&lead, in_gsm7),
        link: link.trim(),
        brand: installation_brand(),
    };
    let whole_title = parts.cut(parts.title.len());
    let everything = parts.with(&whole_title, false, true);
    let without_project = parts.with(&whole_title, false, false);
    let (parts_of_all, parts_without_project) = (
        count_sms_segments(&everything),
        count_sms_segments(&without_project),
    );
    let can_be_cut = parts.title.len() > FEWEST_TITLE_CHARACTERS;

    for most in 1..=MOST_PARTS {
        if parts_of_all <= most {
            return everything;
        }
        if parts_without_project <= most {
            return without_project;
        }
        if !can_be_cut {
            continue;
        }
        // A longer cut never takes fewer parts, so the longest that fits is found by halving.
        let fits = |characters: usize| {
            let text = parts.with(&parts.cut(parts.whole(characters)), true, false);
            count_sms_segments(&text) <= most
        };
        let (mut low, mut high) = (FEWEST_TITLE_CHARACTERS, parts.title.len());
        while low < high {
            let middle = low.midpoint(high);
            if fits(middle) {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        // `low` is the first that does not fit.
        let longest = low.saturating_sub(1);
        if longest < FEWEST_TITLE_CHARACTERS {
            continue;
        }
        let mut plain = parts.whole(longest);
        while plain > 0 && parts.title[plain - 1] == ' ' {
            plain -= 1;
        }
        let cut = [parts.readable(longest), Some(plain)]
            .into_iter()
            .flatten()
            .filter(|characters| *characters >= FEWEST_TITLE_CHARACTERS)
            .map(|characters| parts.with(&parts.cut(characters), true, false))
            .find(|text| count_sms_segments(text) <= most);
        if let Some(cut) = cut {
            return cut;
        }
    }
    if can_be_cut {
        parts.with(
            &parts.cut(parts.whole(FEWEST_TITLE_CHARACTERS)),
            true,
            false,
        )
    } else {
        without_project
    }
}
