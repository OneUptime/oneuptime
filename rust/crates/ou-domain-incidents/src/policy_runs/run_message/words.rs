//! What the message of an on-call run says (Node's `OnCallPolicyRunMessageView`): what is
//! happening, what comes next and when, who was paged and how, and who was not.
//!
//! ```text
//! 📟 Primary is paging for Incident INC-8
//!
//! First line (Level 1 of 2): if nobody acknowledges by 5:28 PM, Level 2 of 2 is next.
//!
//! - Nitin: paged twice · by SMS and email
//! - Sam: not paged · not a member of this project
//!
//! See every step in OneUptime
//! ```
//!
//! An alarm is a message of its own, for when somebody has to act: a level that reached nobody,
//! and an ending that leaves nobody on the record. A run speaks for itself: whoever has the record,
//! or is paged about it by another run, is named in place of what to do.

use super::run::{
    NotPaged, OnCallRun, OtherRun, PagedBy, PagedPerson, RecordTaken, RunOutcome, RunPager,
    RunWait, SkippedLevel,
};
use crate::paging_feed::run_text::page_again_place_with_last;
use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::OnCallRunAlarm;
use ou_markdown::{cut_to_length, utf16_len, FeedMarkdown, MarkdownArg, MarkdownText};
use ou_notifications::{installation_brand, workspace_message_time};

/// The most of a quote a message shows (`ON_CALL_RUN_MAX_RECORD_TITLE_LENGTH`).
const LONGEST_QUOTE: usize = 200;

/// How many names an alarm says before "and 3 others".
const NAMES_IN_AN_ALARM: usize = 5;

/// What somebody does next who reads that nobody could be reached.
const WHEN_NOBODY_WAS_REACHED: &str = "Check who is on call, or page someone yourself.";

/// The key of the alarm about a level that reached nobody.
const LEVEL_ALARM: &str = "nobody-paged-at-a-rule";

/// The key of the alarm about how the run ended.
const ENDING_ALARM: &str = "outcome";

/// A part of a message: as Markdown, and as the plain text a notification shows.
#[derive(Debug, Clone)]
struct Words {
    /// None for a text as somebody wrote it, which is escaped for the place it is put in.
    markdown: Option<MarkdownText>,
    plain: String,
}

impl Words {
    fn text(text: &str) -> Self {
        Self {
            markdown: None,
            plain: text.to_string(),
        }
    }

    fn bold(name: &str) -> Self {
        Self::said("**{}**", &[&Self::text(name)]).shown_as(name)
    }

    fn link(name: &str, url: &str) -> Self {
        Self::said("**[{}]({})**", &[&Self::text(name), &Self::text(url)]).shown_as(name)
    }

    /// A moment each reader is shown in their own time.
    fn moment(moment: MarkdownText) -> Self {
        Self {
            plain: workspace_message_time::to_plain_text(moment.as_str()),
            markdown: Some(moment),
        }
    }

    fn date_and_time(at: DateTime<Utc>) -> Self {
        Self::moment(workspace_message_time::date_and_time(at))
    }

    /// The same Markdown, which a notification shows as `plain`.
    fn shown_as(self, plain: &str) -> Self {
        Self {
            plain: plain.to_string(),
            ..self
        }
    }

    /// `sentence` with its `{}` replaced by `parts`, in their order.
    fn said(sentence: &str, parts: &[&Self]) -> Self {
        let literals: Vec<&str> = sentence.split("{}").collect();
        Self::placed(&literals, parts)
    }

    fn placed(literals: &[&str], parts: &[&Self]) -> Self {
        let args: Vec<MarkdownArg<'_>> = parts.iter().map(|part| part.arg()).collect();
        let mut plain = String::new();
        let mut texts = parts.iter().map(|part| part.plain.as_str());
        for (index, literal) in literals.iter().enumerate() {
            if index > 0 {
                plain.push_str(texts.next().unwrap_or_default());
            }
            plain.push_str(literal);
        }
        Self {
            markdown: Some(FeedMarkdown::template(literals, &args)),
            plain,
        }
    }

    fn joined(parts: &[Self], separator: &str) -> Self {
        let mut literals = vec![""];
        literals.extend(parts.iter().skip(1).map(|_| separator));
        literals.push("");
        Self::placed(&literals, &parts.iter().collect::<Vec<_>>())
    }

    /// "A", "A and B", "A, B and C". One name is written as it is in a list of several.
    fn listed(parts: &[Self]) -> Self {
        match parts.split_last() {
            None => Self::text(""),
            Some((last, [])) => Self::said("{}", &[last]),
            Some((last, rest)) => Self::said("{} and {}", &[&Self::joined(rest, ", "), last]),
        }
    }

    /// The same of the first [`NAMES_IN_AN_ALARM`], with how many more there are.
    fn listed_up_to(parts: &[Self]) -> Self {
        let Some(first) = parts.get(..NAMES_IN_AN_ALARM) else {
            return Self::listed(parts);
        };
        match parts.len() - NAMES_IN_AN_ALARM {
            0 => Self::listed(parts),
            1 => Self::said("{} and 1 other", &[&Self::joined(first, ", ")]),
            others => Self::said(
                "{} and {} others",
                &[&Self::joined(first, ", "), &Self::text(&others.to_string())],
            ),
        }
    }

    fn arg(&self) -> MarkdownArg<'_> {
        match &self.markdown {
            Some(markdown) => MarkdownArg::Markdown(markdown),
            None => MarkdownArg::Text(&self.plain),
        }
    }

    fn into_markdown(self) -> String {
        match self.markdown {
            Some(markdown) => markdown.into_string(),
            None => {
                FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(&self.plain)]).into_string()
            }
        }
    }
}

fn texts(names: &[String]) -> Vec<Words> {
    names.iter().map(|name| Words::text(name)).collect()
}

/// "once", "twice", "3 times".
fn times(count: i64) -> Words {
    match count {
        1 => Words::text("once"),
        2 => Words::text("twice"),
        count => Words::text(&format!("{count} times")),
    }
}

/// What a page that went wrong is said to be, with why.
fn failure(reason: Option<&str>) -> Words {
    Words::text(&reason.map_or_else(
        || "could not be paged".to_string(),
        |reason| format!("could not be paged ({reason})"),
    ))
}

/// Why somebody or something was not paged, as an alarm says it in brackets; none for a level,
/// which the alarm names itself. What went wrong with a page only when `in_full`.
fn reason(not_paged: &NotPaged, in_full: bool) -> Option<Words> {
    Some(match not_paged {
        NotPaged::Away { name, until } => Words::said(
            "{}: away until {}",
            &[&Words::text(name), &Words::date_and_time(*until)],
        ),
        NotPaged::Skipped { name, reason } => Words::text(&format!(
            "{name}: {}",
            reason.as_deref().unwrap_or("not paged")
        )),
        NotPaged::Failed { name, reason } => {
            let reason = reason.as_deref().filter(|_| in_full);
            Words::text(&format!("{name}: {}", failure(reason).plain))
        }
        NotPaged::NobodyNext { schedule } => Words::said(
            "nobody was next in the {} rotation",
            &[&Words::text(schedule)],
        ),
        NotPaged::NobodyOnCall { schedule } => {
            Words::text(&format!("nobody was on call in schedule {schedule}"))
        }
        NotPaged::EmptyTeam { team } => Words::text(&format!("team {team} has no members")),
        NotPaged::EmptyLevel(_) => return None,
    })
}

/// `reasons`, each once, in brackets; nothing for none.
fn in_brackets(reasons: Vec<Words>) -> Words {
    let mut said: Vec<Words> = Vec::new();
    for reason in reasons {
        if said.iter().all(|known| known.plain != reason.plain) {
            said.push(reason);
        }
    }
    if said.is_empty() {
        return Words::text("");
    }
    Words::said(" ({})", &[&Words::joined(&said, "; ")])
}

/// The line of somebody, or of something, that was not paged.
fn not_paged_line(not_paged: &NotPaged) -> Words {
    match not_paged {
        NotPaged::Away { name, until } => Words::said(
            "{}: not paged · away until {}",
            &[&Words::bold(name), &Words::date_and_time(*until)],
        ),
        NotPaged::Skipped { name, reason: None } => {
            Words::said("{}: not paged", &[&Words::bold(name)])
        }
        NotPaged::Skipped {
            name,
            reason: Some(reason),
        } => Words::said(
            "{}: not paged · {}",
            &[&Words::bold(name), &Words::text(reason)],
        ),
        NotPaged::Failed { name, reason } => {
            Words::said("{}: {}", &[&Words::bold(name), &failure(reason.as_deref())])
        }
        NotPaged::NobodyNext { schedule } => Words::said(
            "Nobody was next in the {} rotation",
            &[&Words::bold(schedule)],
        ),
        NotPaged::NobodyOnCall { schedule } => Words::said(
            "Nobody was on call in schedule {}",
            &[&Words::bold(schedule)],
        ),
        NotPaged::EmptyTeam { team } => {
            Words::said("Team {} has no members", &[&Words::bold(team)])
        }
        NotPaged::EmptyLevel(SkippedLevel { level, moved_on_to }) => match moved_on_to {
            Some(next) => Words::said(
                "{}: nobody to page, so {} was paged at once",
                &[&Words::text(level), &Words::text(next)],
            ),
            None => Words::said("{}: nobody to page", &[&Words::text(level)]),
        },
    }
}

/// Whose page reaches somebody in place of this run's.
fn paged_by(by: &PagedBy) -> Words {
    match by {
        PagedBy::Named(name) => Words::bold(name),
        PagedBy::Workflow(name) => Words::said("workflow {}", &[&Words::bold(name)]),
        PagedBy::UnnamedPolicy => Words::text("another on-call policy"),
        PagedBy::Unknown => Words::text("another page"),
    }
}

/// "**Nitin** (covering for Ana): paged twice · by SMS and email".
fn paged_line(person: &PagedPerson, says_teams: bool, is_observer: bool) -> Words {
    let mut why = Vec::new();
    if !person.covering_for.is_empty() {
        let names = Words::listed(&texts(&person.covering_for));
        why.push(Words::said("covering for {}", &[&names]));
    }
    for schedule in &person.next_in_rotation_of {
        why.push(Words::said(
            "next in the {} rotation",
            &[&Words::text(schedule)],
        ));
    }
    if says_teams && !person.teams.is_empty() {
        let names = Words::listed(&texts(&person.teams));
        why.push(Words::said("member of {}", &[&names]));
    }
    let mut who = Words::bold(&person.name);
    if !why.is_empty() {
        who = Words::said("{} ({})", &[&who, &Words::joined(&why, "; ")]);
    }

    let has_answered = person.acknowledged || person.passed_on;
    let mut facts = Vec::new();
    if person.acknowledged {
        facts.push(Words::text(if is_observer {
            "has seen it"
        } else {
            "acknowledged"
        }));
    } else if person.passed_on {
        facts.push(Words::text("escalated"));
    }
    if person.times_paged > 0 {
        facts.push(Words::said("paged {}", &[&times(person.times_paged)]));
    }
    if person.is_being_paged && !person.passed_on {
        facts.push(Words::text("being paged now"));
    }
    if !person.already_paged_by.is_empty() && !has_answered {
        let by: Vec<Words> = person.already_paged_by.iter().map(paged_by).collect();
        facts.push(Words::said(
            "already paged by {}",
            &[&Words::joined(&by, ", ")],
        ));
    }
    if !person.methods.is_empty() {
        let methods: Vec<Words> = person
            .methods
            .iter()
            .map(|name| Words::text(name))
            .collect();
        facts.push(Words::said("by {}", &[&Words::listed(&methods)]));
    }
    if facts.is_empty() {
        return who;
    }
    Words::said("{}: {}", &[&who, &Words::joined(&facts, " · ")])
}

/// The first line of a message, and the line a notification shows of it.
struct Headline {
    markdown: Words,
    plain: String,
}

impl Headline {
    /// The same sentence for both; a notification does without the emoji.
    fn same(emoji: &str, line: Words) -> Self {
        let plain = line.plain.clone();
        Self {
            markdown: Words::said(&format!("{emoji} {{}}"), &[&line]),
            plain,
        }
    }

    fn with_plain(self, line: Words) -> Self {
        Self {
            plain: line.plain,
            ..self
        }
    }
}

impl RunPager {
    /// Who or what pages: first in a sentence, or inside one.
    fn words(&self, in_sentence: bool) -> Words {
        match self {
            Self::Policy { name, url } => Words::link(name, url),
            Self::Workflow { name, url } => {
                let name = match url {
                    Some(url) => Words::link(name, url),
                    None => Words::bold(name),
                };
                let sentence = if in_sentence {
                    "workflow {}"
                } else {
                    "Workflow {}"
                };
                Words::said(sentence, &[&name])
            }
            Self::Person { name } => Words::bold(name),
            Self::Product => Words::text(installation_brand().name()),
        }
    }
}

/// "**Database** is paging Ben and Cho."
fn other_run(run: &OtherRun) -> Words {
    let by = run.pager.words(false);
    if run.people.is_empty() {
        return Words::said("{} is still paging.", &[&by]);
    }
    Words::said(
        "{} is paging {}.",
        &[&by, &Words::listed_up_to(&texts(&run.people))],
    )
}

impl OnCallRun {
    /// The message, as Markdown. Where somebody paged from a chat it `names_record`: there the
    /// record's title is what the page is about, and nothing else says it.
    pub(super) fn markdown(&self, names_record: bool) -> String {
        let mut parts = vec![self.headline().markdown];
        if let Some(quote) = self.quote(names_record) {
            parts.push(Words::said("“{}”", &[&Words::text(&quote)]));
        }
        if let Some(reason) = &self.started_early_reason {
            parts.push(Words::said(
                "**Started early.** {}",
                &[&Words::text(reason)],
            ));
        }
        if self.page_again_number > 0 {
            let place = page_again_place_with_last(self.page_again_number);
            parts.push(Words::said(
                "**Paged again** ({}): still not resolved after it was acknowledged.",
                &[&Words::text(&place)],
            ));
        }
        match self.outcome {
            // Whoever is paged directly is paged at once: there is no level it is on.
            RunOutcome::Paging if !self.is_direct() => parts.push(self.progress()),
            RunOutcome::Waiting => parts.extend(self.waiting()),
            _ => {}
        }
        // A team everybody was paged through is said once, not on every line.
        let says_teams = self.team_of_everyone().is_none();
        let people: Vec<Words> = self
            .paged
            .iter()
            .map(|person| paged_line(person, says_teams, self.is_observer_page))
            .chain(self.not_paged.iter().map(not_paged_line))
            .collect();
        if !people.is_empty() {
            parts.push(Words::said("- {}", &[&Words::joined(&people, "\n- ")]));
        }
        if self.is_direct() && self.outcome == RunOutcome::NobodyReached {
            parts.push(self.what_is_left(WHEN_NOBODY_WAS_REACHED));
        }
        // The page that lists them is deleted with the record.
        if self.outcome != RunOutcome::RecordDeleted {
            parts.push(Words::said(
                "[See every step in {}]({})",
                &[
                    &Words::text(installation_brand().name()),
                    &Words::text(&self.url),
                ],
            ));
        }
        Words::joined(&parts, "\n\n").into_markdown()
    }

    /// The message as the line a notification shows.
    pub(super) fn plain_text(&self, names_record: bool) -> String {
        let line = self.headline().plain;
        match self.quote(names_record) {
            Some(quote) => format!("{line}: {quote}"),
            None => line,
        }
    }

    /// Whether no policy pages: people, a team or a schedule were paged by name.
    fn is_direct(&self) -> bool {
        !matches!(self.pager, RunPager::Policy { .. })
    }

    /// Whether a person paged: then the paging stops, not the person.
    fn is_of_person(&self) -> bool {
        matches!(self.pager, RunPager::Person { .. })
    }

    /// What the person who paged wrote, else the record's title, on one line, cut to what a chat
    /// shows at a glance.
    fn quote(&self, names_record: bool) -> Option<String> {
        let title = names_record.then_some(self.record_title.as_str());
        let quote = self
            .page_message
            .as_deref()
            .or(title)?
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if quote.is_empty() {
            return None;
        }
        if utf16_len(&quote) <= LONGEST_QUOTE {
            return Some(quote);
        }
        let start = cut_to_length(&quote, LONGEST_QUOTE - 1);
        Some(format!("{}…", start.trim_end()))
    }

    /// The one team everybody was paged through; none when somebody was paged another way.
    fn team_of_everyone(&self) -> Option<&str> {
        let [team] = self.paged.first()?.teams.as_slice() else {
            return None;
        };
        self.paged
            .iter()
            .all(|person| person.teams.as_slice() == std::slice::from_ref(team))
            .then_some(team.as_str())
    }

    /// Who has the record, or is paged about it by another run: then nobody else has to be found.
    fn who_else_is_on_it(&self) -> Option<Words> {
        let noun = &Words::text(self.record_noun);
        match &self.beside.taken {
            Some(RecordTaken::Acknowledged { by: Some(name) }) => Some(Words::said(
                "{} acknowledged the {} already.",
                &[&Words::bold(name), noun],
            )),
            Some(RecordTaken::Acknowledged { by: None }) => {
                Some(Words::said("The {} is acknowledged already.", &[noun]))
            }
            Some(RecordTaken::Resolved) => {
                Some(Words::said("The {} is resolved already.", &[noun]))
            }
            None => {
                let others: Vec<Words> = self.beside.paging.iter().map(other_run).collect();
                (!others.is_empty()).then(|| Words::joined(&others, " "))
            }
        }
    }

    /// Who else is on the record, or what somebody has to do as nobody is.
    fn what_is_left(&self, to_do: &str) -> Words {
        self.who_else_is_on_it()
            .unwrap_or_else(|| Words::said(to_do, &[]))
    }

    /// The line a notification shows of an alarm: `what` happened, and who else is on the record.
    fn on_a_phone(&self, what: &str) -> String {
        match self.who_else_is_on_it() {
            Some(other) => format!("{what}. {}", other.plain),
            None => what.to_string(),
        }
    }

    fn record(&self) -> Words {
        if self.outcome == RunOutcome::RecordDeleted {
            // It has no page any more.
            return Words::bold(&self.record_label);
        }
        Words::link(&self.record_label, &self.record_url)
    }

    /// Its first line: how the run stands.
    fn headline(&self) -> Headline {
        let who = &self.pager.words(false);
        let by = &self.pager.words(true);
        let record = &self.record();
        let team = self
            .team_of_everyone()
            .filter(|_| self.is_direct())
            .map(Words::bold);
        if let Some(headline) = self.observers_headline(who, by, record, team.as_ref()) {
            return headline;
        }
        let so_stopped = &self.so_paging_stopped(by);
        let state = self.outcome_detail.as_deref().map(Words::bold);
        match self.outcome {
            RunOutcome::Waiting => Headline::same(
                "⏳",
                Words::said("{} is waiting to page for {}", &[who, record]),
            ),
            RunOutcome::HandledWhileWaiting => match &state {
                Some(state) => Headline::same(
                    "✅",
                    Words::said(
                        "{} moved to {}, so {} did not page anyone",
                        &[record, state, by],
                    ),
                ),
                None => Headline::same(
                    "✅",
                    Words::said(
                        "{} is being handled, so {} did not page anyone",
                        &[record, by],
                    ),
                )
                .with_plain(Words::said("{} did not page anyone for {}", &[who, record])),
            },
            RunOutcome::Paging => {
                let line = match &team {
                    _ if self.page_again_number > 0 => {
                        Words::said("{} is paging again for {}", &[who, record])
                    }
                    Some(team) => Words::said("{} is paging {} for {}", &[who, team, record]),
                    None => Words::said("{} is paging for {}", &[who, record]),
                };
                Headline::same("📟", line)
            }
            RunOutcome::Acknowledged | RunOutcome::PageAnswered => {
                // Who answers a person's page answers the page: the record may be somebody else's.
                let is_page_only = self.outcome == RunOutcome::PageAnswered;
                let sentence = if is_page_only || self.is_of_person() {
                    "{} acknowledged the page for {}"
                } else {
                    "{} acknowledged {}"
                };
                let line = Words::said(sentence, &[&self.somebody(), record]);
                Headline::same("✅", Words::said("{}, {}", &[&line, so_stopped])).with_plain(line)
            }
            RunOutcome::RecordHandled => match &state {
                Some(state) => Headline::same(
                    "✅",
                    Words::said("{} moved to {}, {}", &[record, state, so_stopped]),
                ),
                None => Headline::same(
                    "✅",
                    Words::said("{} is being handled, {}", &[record, so_stopped]),
                )
                .with_plain(self.stopped_paging(who, record)),
            },
            RunOutcome::RecordDeleted => Headline::same(
                "🗑️",
                if self.paged.is_empty() && !self.is_of_person() {
                    Words::said("{} was deleted, so {} did not page anyone", &[record, by])
                } else {
                    Words::said("{} was deleted, {}", &[record, so_stopped])
                },
            ),
            RunOutcome::PolicyArchived => Headline::same(
                "⏹️",
                Words::said(
                    "{} stopped paging for {}: the policy was archived",
                    &[who, record],
                ),
            ),
            RunOutcome::NobodyAcknowledged => self.nobody_acknowledged(who, record, team.as_ref()),
            RunOutcome::NobodyAnswered => Headline::same(
                "⚠️",
                match &team {
                    Some(team) => Words::said(
                        "Nobody in {} answered the page from {} for {}",
                        &[team, by, record],
                    ),
                    None => Words::said("Nobody answered the page from {} for {}", &[by, record]),
                },
            ),
            RunOutcome::EverybodyPassedOn => Headline::same(
                "⚠️",
                if self.who_else_is_on_it().is_some() {
                    Words::said("Everybody paged by {} for {} escalated it", &[by, record])
                } else {
                    Words::said(
                        "Nobody could take {}: everybody paged by {} escalated it",
                        &[record, by],
                    )
                },
            ),
            RunOutcome::NobodyReached => Headline::same(
                "⚠️",
                Words::said("{} could not reach anyone for {}", &[who, record]),
            ),
            RunOutcome::Failed => {
                let line = if self.paged.is_empty() {
                    Words::said("{} could not page anyone for {}", &[who, record])
                } else {
                    self.stopped_paging(who, record)
                };
                match self.outcome_detail.as_deref() {
                    Some(detail) => {
                        Headline::same("❌", Words::said("{}: {}", &[&line, &Words::text(detail)]))
                            .with_plain(line)
                    }
                    None => Headline::same("❌", line),
                }
            }
        }
    }

    fn somebody(&self) -> Words {
        Words::bold(self.acknowledged_by.as_deref().unwrap_or("Someone"))
    }

    fn so_paging_stopped(&self, by: &Words) -> Words {
        if self.is_of_person() {
            Words::said("so paging stopped", &[])
        } else {
            Words::said("so {} stopped paging", &[by])
        }
    }

    fn stopped_paging(&self, who: &Words, record: &Words) -> Words {
        if self.is_of_person() {
            Words::said("Paging stopped for {}", &[record])
        } else {
            Words::said("{} stopped paging for {}", &[who, record])
        }
    }

    /// The first line of an observers' page where it reads differently from a responder's: whoever
    /// answers it has seen it, and the record is not acknowledged by that.
    fn observers_headline(
        &self,
        who: &Words,
        by: &Words,
        record: &Words,
        team: Option<&Words>,
    ) -> Option<Headline> {
        if !self.is_observer_page {
            return None;
        }
        Some(match self.outcome {
            RunOutcome::Waiting => Headline::same(
                "⏳",
                Words::said("{} is waiting to page as observers for {}", &[who, record]),
            ),
            RunOutcome::Paging => Headline::same(
                "👀",
                match team {
                    Some(team) => {
                        Words::said("{} is paging {} as observers for {}", &[who, team, record])
                    }
                    None => Words::said("{} is paging as observers for {}", &[who, record]),
                },
            ),
            RunOutcome::Acknowledged => {
                let line = Words::said("{} has seen the page for {}", &[&self.somebody(), record]);
                Headline::same(
                    "👀",
                    Words::said(
                        "{}, {}. Paged as an observer: the {} is not acknowledged by this.",
                        &[
                            &line,
                            &self.so_paging_stopped(by),
                            &Words::text(self.record_noun),
                        ],
                    ),
                )
                .with_plain(line)
            }
            RunOutcome::NobodyAcknowledged | RunOutcome::NobodyAnswered => Headline::same(
                "ℹ️",
                match team {
                    Some(team) => Words::said(
                        "Nobody in {} answered the observer page from {} for {}",
                        &[team, by, record],
                    ),
                    None => Words::said(
                        "Nobody answered the observer page from {} for {}",
                        &[by, record],
                    ),
                },
            ),
            _ => return None,
        })
    }

    fn nobody_acknowledged(&self, who: &Words, record: &Words, team: Option<&Words>) -> Headline {
        // The record of a page again was acknowledged earlier: its page was not answered.
        if self.page_again_number > 0 {
            return Headline::same(
                "⚠️",
                Words::said("{} paged again for {} and nobody answered", &[who, record]),
            )
            .with_plain(Words::said(
                "Nobody answered the page again for {}",
                &[record],
            ));
        }
        let line = match team {
            _ if !self.is_direct() => Words::said(
                "{} went through every escalation rule for {} and nobody acknowledged",
                &[who, record],
            ),
            Some(team) => Words::said(
                "{} paged {} for {} and nobody acknowledged",
                &[who, team, record],
            ),
            None => Words::said("{} paged for {} and nobody acknowledged", &[who, record]),
        };
        Headline::same("⚠️", line).with_plain(Words::said("Nobody acknowledged {}", &[record]))
    }

    /// What a run that waits waits for, and when it starts.
    fn waiting(&self) -> Option<Words> {
        let Some(starts_at) = self.paging_starts_at else {
            return self.wait.map(|wait| {
                Words::said(
                    match wait {
                        RunWait::WorkingHours => "**Waiting for working hours.**",
                        RunWait::OnCallHours => "**Waiting for on-call hours.**",
                    },
                    &[],
                )
            });
        };
        Some(Words::said(
            match self.wait {
                Some(RunWait::WorkingHours) => "**Waiting for working hours.** Paging starts {}.",
                Some(RunWait::OnCallHours) => "**Waiting for on-call hours.** Nobody is meant to be on call now. Paging starts {}.",
                None => "Paging starts {}.",
            },
            &[&Words::date_and_time(starts_at)],
        ))
    }

    /// The level it is on, and what happens next, and when.
    fn progress(&self) -> Words {
        let Some(level) = &self.level else {
            return Words::said("**Starting**", &[]);
        };
        let repeat = match self.repeat_number {
            0 => String::new(),
            number if self.repeats_allowed >= number => {
                format!(", repeat {number} of {}", self.repeats_allowed)
            }
            number => format!(", repeat {number}"),
        };
        let when = match (self.escalates_after_minutes, self.next_step_at) {
            (..=0, _) => Words::text("within a minute"),
            (_, Some(at)) => {
                let time = Words::moment(workspace_message_time::time(at));
                Words::said("by {}", &[&time])
            }
            (1, None) => Words::text("within 1 minute"),
            (minutes, None) => Words::text(&format!("within {minutes} minutes")),
        };
        let sentence = if self.next_level.is_some() {
            "{}{}: if nobody acknowledges {}, {} is next."
        } else if self.repeat_number < self.repeats_allowed {
            "{}{}: if nobody acknowledges {}, the policy starts again from Level 1."
        } else {
            "{}{}: if nobody acknowledges {}, paging stops."
        };
        let next = Words::text(self.next_level.as_deref().unwrap_or_default());
        Words::said(
            sentence,
            &[&Words::bold(level), &Words::text(&repeat), &when, &next],
        )
    }

    /// Who was paged, as an alarm says it: the people of a team in brackets after it.
    fn paged_names(&self) -> Words {
        if self.paged.is_empty() {
            return Words::text("nobody");
        }
        let mut entries: Vec<(Option<&String>, Vec<Words>)> = Vec::new();
        for person in &self.paged {
            let team = person.teams.first();
            let name = Words::text(&person.name);
            match entries
                .iter_mut()
                .find(|(known, _)| team.is_some() && *known == team)
            {
                Some((_, names)) => names.push(name),
                None => entries.push((team, vec![name])),
            }
        }
        let said: Vec<Words> = entries
            .into_iter()
            .map(|(team, names)| {
                let names = Words::listed_up_to(&names);
                match team {
                    Some(team) => Words::said("{} ({})", &[&Words::text(team), &names]),
                    None => names,
                }
            })
            .collect();
        Words::listed_up_to(&said)
    }

    /// The new messages the run calls for now, each once in a run by its key. None for an
    /// observers' page: however it ends, nobody has to take the record because of it.
    pub(super) fn alarms(&self) -> Vec<OnCallRunAlarm> {
        if self.is_observer_page {
            return Vec::new();
        }
        self.level_alarm()
            .into_iter()
            .chain(self.ending_alarm())
            .collect()
    }

    /// The first level that reached nobody, while somebody has to take the record.
    fn level_alarm(&self) -> Option<OnCallRunAlarm> {
        let (SkippedLevel { level, moved_on_to }, why) = self.level_without_reach.as_ref()?;
        if matches!(
            self.outcome,
            RunOutcome::Acknowledged
                | RunOutcome::PageAnswered
                | RunOutcome::RecordHandled
                | RunOutcome::HandledWhileWaiting
                | RunOutcome::RecordDeleted
        ) {
            return None;
        }
        let mut reasons: Vec<Words> = why.iter().filter_map(|why| reason(why, false)).collect();
        if reasons.is_empty() {
            reasons.push(Words::text("the rule has nobody to page"));
        }
        let level = Words::text(level);
        let what = Words::said(
            "{} paged nobody at {} for {}",
            &[&self.pager.words(false), &level, &self.record()],
        );
        let why = in_brackets(reasons);
        let (markdown, text) = match moved_on_to {
            // The next level was paged that moment: what is left to do is to fix the policy.
            Some(next) => {
                let next = Words::text(next);
                (
                    Words::said(
                        "⚠️ {}{}, so {} was paged at once. Fix the policy so this level pages someone.",
                        &[&what, &why, &next],
                    ),
                    Words::said("{}, so {} was paged at once", &[&what, &next]),
                )
            }
            None => (
                Words::said(
                    "⚠️ {}{}. If nobody is on it yet, page someone or fix the policy.",
                    &[&what, &why],
                ),
                what,
            ),
        };
        Some(alarm(LEVEL_ALARM, markdown, text.plain))
    }

    /// An ending that leaves nobody on the record.
    fn ending_alarm(&self) -> Option<OnCallRunAlarm> {
        let who = &self.pager.words(false);
        let by = &self.pager.words(true);
        let record = &self.record();
        let paged = &self.paged_names();
        let repeated = match self.repeat_number {
            0 => Words::text(""),
            number => Words::said(" (repeated {})", &[&times(number)]),
        };
        let (markdown, text) = match self.outcome {
            RunOutcome::NobodyAcknowledged if self.page_again_number > 0 => (
                Words::said(
                    "⚠️ Nobody answered the page again for {}: it is still not resolved. {} paged {}, went through every escalation rule{} and has stopped paging. Someone needs to take it.",
                    &[record, who, paged, &repeated],
                ),
                Words::said(
                    "Nobody answered the page again for {}: someone needs to take it",
                    &[record],
                )
                .plain,
            ),
            RunOutcome::NobodyAcknowledged => (
                Words::said(
                    if !self.is_direct() {
                        "⚠️ Nobody has acknowledged {}. {} paged {}, went through every escalation rule{} and has stopped paging. Someone needs to take it."
                    } else if self.is_of_person() {
                        "⚠️ Nobody has acknowledged {}. {} paged {}, and paging has stopped. Someone needs to take it."
                    } else {
                        "⚠️ Nobody has acknowledged {}. {} paged {}, and has stopped paging. Someone needs to take it."
                    },
                    &[record, who, paged, &repeated],
                ),
                Words::said(
                    "Nobody has acknowledged {}: someone needs to take it",
                    &[record],
                )
                .plain,
            ),
            RunOutcome::NobodyAnswered => (
                Words::said(
                    "⚠️ Nobody answered the page for {}: {} paged {}, and paging has stopped. Page someone else, or reach them another way.",
                    &[record, who, paged],
                ),
                self.headline().plain,
            ),
            RunOutcome::EverybodyPassedOn => match self.who_else_is_on_it() {
                Some(other) => {
                    let what = Words::said(
                        "Everybody paged by {} for {} escalated it",
                        &[by, record],
                    );
                    (
                        Words::said("⚠️ {} ({}). {}", &[&what, paged, &other]),
                        self.on_a_phone(&what.plain),
                    )
                }
                None => (
                    Words::said(
                        "⚠️ Nobody can take {}: everybody paged by {} escalated it ({}). Someone needs to take it.",
                        &[record, by, paged],
                    ),
                    Words::said("Nobody can take {}: someone needs to take it", &[record]).plain,
                ),
            },
            RunOutcome::NobodyReached => self.reached_nobody_alarm(who, by, record),
            RunOutcome::Failed => self.failure_alarm(who, record),
            RunOutcome::PolicyArchived => {
                let to_do = if self.beside.is_one_waiting {
                    "Nobody else is being paged now: someone needs to take it."
                } else {
                    "Nobody else will be paged: someone needs to take it."
                };
                (
                    Words::said(
                        "⏹️ {} stopped paging for {} because the policy was archived. {}",
                        &[who, record, &self.what_is_left(to_do)],
                    ),
                    self.on_a_phone(&self.headline().plain),
                )
            }
            _ => return None,
        };
        Some(alarm(ENDING_ALARM, markdown, text))
    }

    /// It paged nobody. That nobody was paged for the record is said only where no other run paged
    /// anybody about it either.
    fn reached_nobody_alarm(&self, who: &Words, by: &Words, record: &Words) -> (Words, String) {
        let why = &if self.is_direct() {
            let not_paged = self.not_paged.iter();
            in_brackets(not_paged.filter_map(|one| reason(one, true)).collect())
        } else {
            Words::text("")
        };
        let left = &self.what_is_left(WHEN_NOBODY_WAS_REACHED);
        if self.beside.has_paged_somebody || self.who_else_is_on_it().is_some() {
            let what = Words::said("{} could not reach anyone for {}", &[who, record]);
            let markdown = if self.is_direct() {
                Words::said("⚠️ {}{}. {}", &[&what, why, left])
            } else {
                Words::said(
                    "⚠️ {} paged nobody for {}: none of its escalation rules reached anyone. {}",
                    &[who, record, left],
                )
            };
            return (markdown, self.on_a_phone(&what.plain));
        }
        let markdown = if self.is_direct() {
            Words::said(
                "⚠️ Nobody was paged for {}: {} could not reach anyone{}. {}",
                &[record, by, why, left],
            )
        } else {
            Words::said(
                "⚠️ Nobody was paged for {}: no escalation rule of {} reached anyone. {}",
                &[record, who, left],
            )
        };
        let text = Words::said(
            "Nobody was paged for {}: {} could not reach anyone",
            &[record, by],
        );
        (markdown, text.plain)
    }

    /// It went wrong before anybody was paged, or part way.
    fn failure_alarm(&self, who: &Words, record: &Words) -> (Words, String) {
        let what = if self.paged.is_empty() {
            Words::said("{} could not page anyone for {}", &[who, record])
        } else {
            let stopped = self.stopped_paging(who, record);
            Words::said("{} before anyone acknowledged", &[&stopped])
        };
        let detail = match self.outcome_detail.as_deref() {
            None => Words::said(".", &[]),
            Some(detail) if detail.ends_with(['.', '!', '?']) => {
                Words::said(": {}", &[&Words::text(detail)])
            }
            Some(detail) => Words::said(": {}.", &[&Words::text(detail)]),
        };
        let left = self.what_is_left("Page someone yourself.");
        let markdown = Words::said("❌ {}{} {}", &[&what, &detail, &left]);
        (markdown, self.on_a_phone(&what.plain))
    }
}

fn alarm(key: &str, markdown: Words, text: String) -> OnCallRunAlarm {
    OnCallRunAlarm {
        key: key.to_string(),
        markdown: markdown.into_markdown(),
        text,
    }
}
