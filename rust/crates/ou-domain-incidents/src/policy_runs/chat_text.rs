//! What an on-call policy's channels and its feed are told of its roster, in one line (Node's
//! `Utils/OnCall/OnCallChatText.ts`):
//!
//! ```text
//! 📞 @Ana is now on call for Payments until Fri at 5:50 PM, then @Bob.
//! 📞 @Ana is still on call for Payments until Fri at 5:50 PM. Ivy was to cover for @Ana until Thu at 5:50 PM, but hasn't joined the project yet.
//! ➡️ @Bob is next on call for Payments, from Fri at 5:50 PM.
//! ⚠️ Nobody is on call for Payments until Fri at 5:50 PM, when @Bob takes over.
//! 🌙 Off hours for Payments until Mon at 8:00 AM, when @Ana takes over. Pages that reach nobody wait until then.
//! 🌙 Off hours for Payments until Mon at 8:00 AM. ⚠️ Nobody is on call from then until Wed at 8:00 AM, when @Ana takes over.
//! 🔁 Added an override on Payments: @Bob covers for @Ana from Fri at 5:50 PM to Sat at 5:50 PM.
//! ```
//!
//! Someone only invited to the project can be in a schedule's rotation, and nothing pages them
//! until they join: their turn is a gap, and the lines say so and why, rather than name them
//! as covering. When an override names them to cover, whoever is away stays on call.
//!
//! The people, the policy and how a moment reads where the line goes are handed in.

use chrono::{DateTime, Utc};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};

/// How a moment reads where the line goes (`OnCallMomentText`).
pub type MomentText<'a> = &'a (dyn Fn(DateTime<Utc>) -> MarkdownText + Send + Sync);

/// Why somebody a schedule's rotation reaches is paged by nothing (`OnCallNotPagedBecause`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NotPagedBecause {
    /// Invited to the project, and has not joined it yet.
    NotJoinedYet,
    /// Not a member of the project: they left it, or it could not be read.
    #[default]
    NotAMember,
}

impl NotPagedBecause {
    /// What a line says of them, after their name.
    pub(super) fn in_words(self) -> &'static str {
        match self {
            Self::NotJoinedYet => "hasn't joined the project yet",
            Self::NotAMember => "isn't a member of the project",
        }
    }
}

/// Somebody a schedule's rotation reaches whom nothing pages, as a line says them: their name -
/// empty when there is none to say, never an address - and why (`OnCallNotPagedPerson`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotPagedPerson {
    /// Their name.
    pub name: MarkdownText,
    /// Why nothing pages them.
    pub because: NotPagedBecause,
}

/// Somebody who was to cover for whoever is on call, and whom nothing pages: the shift stays with
/// the person who is away.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbsentCover {
    /// Their name, as it was typed; empty when there is none to say.
    pub name: String,
    /// Why nothing pages them.
    pub because: NotPagedBecause,
    /// Until when they were to cover.
    pub until: DateTime<Utc>,
    /// Whether nobody was told of it yet.
    pub is_news: bool,
}

/// Who takes over: somebody paged, or somebody nothing pages.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum NextPerson {
    /// Nobody to name.
    #[default]
    Nobody,
    /// Somebody who is paged.
    Paged(MarkdownText),
    /// Somebody nothing pages.
    NotPaged(NotPagedPerson),
}

impl NextPerson {
    /// Their name, when they are paged and have one to say.
    fn paged(&self) -> Option<&MarkdownText> {
        match self {
            Self::Paged(name) if !name.is_empty() => Some(name),
            _ => None,
        }
    }
}

fn md(literals: &[&str], values: &[MarkdownArg<'_>]) -> MarkdownText {
    FeedMarkdown::template(literals, values)
}

fn m(text: &MarkdownText) -> MarkdownArg<'_> {
    MarkdownArg::Markdown(text)
}

/// Markdown written here, with nothing of anybody's in it.
fn words(text: &str) -> MarkdownText {
    md(&[text], &[])
}

/// The policy, linked to its page: "[Payments](...)", or "[Payments](...) (Primary)" with the
/// schedule whose roster changed.
pub fn policy(name: &str, link: &str, schedule_name: Option<&str>) -> MarkdownText {
    let name = Some(name.trim())
        .filter(|name| !name.is_empty())
        .unwrap_or("On-call policy");
    let (name, link) = (MarkdownArg::Text(name), MarkdownArg::Text(link));
    match schedule_name.map(str::trim).filter(|name| !name.is_empty()) {
        Some(schedule) => md(
            &["[", "](", ") (", ")"],
            &[name, link, MarkdownArg::Text(schedule)],
        ),
        None => md(&["[", "](", ")"], &[name, link]),
    }
}

/// Why nothing pages somebody the rotation reaches: "Ivy is on call but hasn't joined the
/// project yet", "Ivy is next but ...", or, with no name to say, "the person on call hasn't
/// joined the project yet".
fn why_not_paged(person: &NotPagedPerson, is_next: bool) -> MarkdownText {
    let state = person.because.in_words();
    if person.name.is_empty() {
        let who = if is_next {
            "the next person"
        } else {
            "the person on call"
        };
        return words(&format!("{who} {state}"));
    }
    let turn = if is_next { "next" } else { "on call" };
    let says = format!(" is {turn} but {state}");
    md(&["", says.as_str()], &[m(&person.name)])
}

/// " through schedule Primary": what a line that says nobody is paged is about - the schedule,
/// not the whole policy. Nothing for a schedule with no name.
fn through_schedule(schedule: &str) -> MarkdownText {
    match schedule.trim() {
        "" => MarkdownText::default(),
        name => md(&[" through schedule ", ""], &[MarkdownArg::Text(name)]),
    }
}

/// A hand-off: who is on call now, until when and, where the line names them, who takes over
/// then. A next person nothing pages is no one to take over: then nobody is paged, and the line
/// says why. Somebody who joined the project during their shift says so: nothing paged them
/// until now.
pub fn now_on_call(
    person: &MarkdownText,
    policy: &MarkdownText,
    until: Option<DateTime<Utc>>,
    next: &NextPerson,
    has_just_joined: bool,
    moment: MomentText<'_>,
) -> MarkdownText {
    let is_now = if has_just_joined {
        " has joined the project and is now on call for "
    } else {
        " is now on call for "
    };
    let on_call = md(&["📞 ", is_now, ""], &[m(person), m(policy)]);
    let until = until.map(|until| md(&[" until ", ""], &[m(&moment(until))]));
    let until_text = until.clone().unwrap_or_default();
    if let NextPerson::NotPaged(next) = next {
        return md(
            &["", "", ", then nobody: ", "."],
            &[m(&on_call), m(&until_text), m(&why_not_paged(next, true))],
        );
    }
    match (until, next.paged()) {
        (Some(until), Some(next)) => md(
            &["", "", ", then ", "."],
            &[m(&on_call), m(&until), m(next)],
        ),
        (Some(until), None) => md(&["", "", "."], &[m(&on_call), m(&until)]),
        (None, Some(next)) => md(&["", ". ", " is next."], &[m(&on_call), m(next)]),
        (None, None) => md(&["", "."], &[m(&on_call)]),
    }
}

/// Whoever is on call stays on call, as somebody was to cover for them: until when their shift goes
/// on. [`why_not_covered`] follows it.
pub(super) fn still_on_call(
    person: &MarkdownText,
    policy: &MarkdownText,
    until: Option<DateTime<Utc>>,
    moment: MomentText<'_>,
) -> MarkdownText {
    let on_call = md(
        &["📞 ", " is still on call for ", ""],
        &[m(person), m(policy)],
    );
    match until.map(moment) {
        Some(until) => md(&["", " until ", "."], &[m(&on_call), m(&until)]),
        None => md(&["", "."], &[m(&on_call)]),
    }
}

/// Why `person` is on call though somebody was to cover for them: "**Ivy** was to cover for @Ana
/// until ..., but hasn't joined the project yet."
pub(super) fn why_not_covered(
    person: &MarkdownText,
    cover: &AbsentCover,
    moment: MomentText<'_>,
) -> MarkdownText {
    let until = moment(cover.until);
    let state = cover.because.in_words();
    if cover.name.is_empty() {
        let ending = format!(" {state}.");
        return md(
            &["Whoever was to cover for ", " until ", ending.as_str()],
            &[m(person), m(&until)],
        );
    }
    let ending = format!(", but {state}.");
    md(
        &["**", "** was to cover for ", " until ", ending.as_str()],
        &[MarkdownArg::Text(&cover.name), m(person), m(&until)],
    )
}

/// Who takes over at the next hand-off, and when - or, when nothing pages them, that nobody
/// will be paged then through `schedule`, and why.
pub fn next_on_call(
    next: &NextPerson,
    policy: &MarkdownText,
    from: Option<DateTime<Utc>>,
    schedule: &str,
    has_just_joined: bool,
    moment: MomentText<'_>,
) -> MarkdownText {
    let from = from.map(moment);
    if let NextPerson::NotPaged(next) = next {
        let why = why_not_paged(next, true);
        let through = through_schedule(schedule);
        return match from {
            Some(from) => md(
                &["⚠️ Nobody will be paged for ", "", " from ", ": ", "."],
                &[m(policy), m(&through), m(&from), m(&why)],
            ),
            None => md(
                &[
                    "⚠️ Nobody will be paged for ",
                    "",
                    " after this shift: ",
                    ".",
                ],
                &[m(policy), m(&through), m(&why)],
            ),
        };
    }
    let is_next = if has_just_joined {
        " has joined the project and is next on call for "
    } else {
        " is next on call for "
    };
    let nobody = MarkdownText::default();
    let person = next.paged().unwrap_or(&nobody);
    match from {
        Some(from) => md(
            &["➡️ ", is_next, ", from ", "."],
            &[m(person), m(policy), m(&from)],
        ),
        None => md(&["➡️ ", is_next, "."], &[m(person), m(policy)]),
    }
}

/// Nobody on call: alerts that reach the schedule page no one. When somebody's turn comes
/// later, who and when - or, when nothing pages them either, that nobody is paged then, and
/// why.
pub fn nobody_on_call(
    policy: &MarkdownText,
    next: &NextPerson,
    from: Option<DateTime<Utc>>,
    moment: MomentText<'_>,
) -> MarkdownText {
    let from = from.map(moment);
    if let NextPerson::NotPaged(next) = next {
        let why = why_not_paged(next, true);
        return match from {
            Some(from) => md(
                &[
                    "⚠️ Nobody is on call for ",
                    ", and nobody will be paged from ",
                    " either: ",
                    ".",
                ],
                &[m(policy), m(&from), m(&why)],
            ),
            None => md(
                &[
                    "⚠️ Nobody is on call for ",
                    ", and nobody will be paged on the next shift either: ",
                    ".",
                ],
                &[m(policy), m(&why)],
            ),
        };
    }
    match (next.paged(), from) {
        (Some(next), Some(from)) => md(
            &[
                "⚠️ Nobody is on call for ",
                " until ",
                ", when ",
                " takes over.",
            ],
            &[m(policy), m(&from), m(next)],
        ),
        (Some(next), None) => md(
            &["⚠️ Nobody is on call for ", ". ", " is next."],
            &[m(policy), m(next)],
        ),
        (None, _) => md(
            &[
                "⚠️ Nobody is on call for ",
                ", and no later shift is scheduled.",
            ],
            &[m(policy)],
        ),
    }
}

/// Somebody was on call, and now nobody is meant to be: the schedule covers only its layers'
/// active hours, and is outside them. Not a gap, so no warning: a page that reaches nobody
/// meanwhile waits for the hours to begin, and the line says so. Who is next, when nothing will
/// page them, is the gap ahead.
pub fn off_hours(
    policy: &MarkdownText,
    until: Option<DateTime<Utc>>,
    next: &NextPerson,
    moment: MomentText<'_>,
) -> MarkdownText {
    let off_hours = match until {
        Some(until) => md(
            &["🌙 Off hours for ", " until ", ""],
            &[m(policy), m(&moment(until))],
        ),
        None => md(&["🌙 Off hours for ", ""], &[m(policy)]),
    };
    if let NextPerson::NotPaged(next) = next {
        return md(
            &["", ". ⚠️ Nobody will be paged then either: ", "."],
            &[m(&off_hours), m(&why_not_paged(next, true))],
        );
    }
    match (until, next.paged()) {
        (None, _) => md(
            &["", ". Pages that reach nobody wait for the on-call hours."],
            &[m(&off_hours)],
        ),
        (Some(_), Some(next)) => md(
            &[
                "",
                ", when ",
                " takes over. Pages that reach nobody wait until then.",
            ],
            &[m(&off_hours), m(next)],
        ),
        (Some(_), None) => md(
            &["", ". Pages that reach nobody wait until then."],
            &[m(&off_hours)],
        ),
    }
}

/// Off hours that end with nobody on call: the on-call hours begin at `until`, and the next shift
/// starts `from` a later moment, or never does. The gap is told with the off hours before it, while
/// somebody can still be found for it.
pub(super) fn off_hours_before_a_gap(
    policy: &MarkdownText,
    until: DateTime<Utc>,
    next: &NextPerson,
    from: Option<DateTime<Utc>>,
    moment: MomentText<'_>,
) -> MarkdownText {
    let gap = md(
        &[
            "🌙 Off hours for ",
            " until ",
            ". ⚠️ Nobody is on call from then",
        ],
        &[m(policy), m(&moment(until))],
    );
    let Some(from) = from.map(moment) else {
        return md(&["", " on, and no later shift is scheduled."], &[m(&gap)]);
    };
    if let NextPerson::NotPaged(next) = next {
        return md(
            &["", " on, and nobody will be paged from ", " either: ", "."],
            &[m(&gap), m(&from), m(&why_not_paged(next, true))],
        );
    }
    match next.paged() {
        Some(next) => md(
            &["", " until ", ", when ", " takes over."],
            &[m(&gap), m(&from), m(next)],
        ),
        None => md(&["", " until ", "."], &[m(&gap), m(&from)]),
    }
}

/// Somebody on call whom nothing pages - only invited to the project, or no longer in it:
/// alerts that reach the schedule page no one until their shift ends. Through which schedule,
/// until when, who takes over then when somebody paged does, and why.
pub fn nobody_paged(
    policy: &MarkdownText,
    schedule: &str,
    on_call: &NotPagedPerson,
    until: Option<DateTime<Utc>>,
    next: &NextPerson,
    moment: MomentText<'_>,
) -> MarkdownText {
    let why = why_not_paged(on_call, false);
    let paged = md(
        &["⚠️ Nobody is paged for ", "", ""],
        &[m(policy), m(&through_schedule(schedule))],
    );
    let until = until.map(moment);
    match (until, next.paged()) {
        (Some(until), Some(next)) => md(
            &["", " until ", ", when ", " takes over: ", "."],
            &[m(&paged), m(&until), m(next), m(&why)],
        ),
        (Some(until), None) => md(
            &["", " until ", ": ", "."],
            &[m(&paged), m(&until), m(&why)],
        ),
        (None, Some(next)) => md(
            &["", ": ", ". ", " is next."],
            &[m(&paged), m(&why), m(next)],
        ),
        (None, None) => md(&["", ": ", "."], &[m(&paged), m(&why)]),
    }
}

/// An override, as a line about it is handed it (`OnCallOverrideLine`).
#[derive(Clone, Copy)]
pub struct OverrideLine<'a> {
    /// The policy, or what it is on.
    pub policy: &'a MarkdownText,
    /// Who is covered: whom the rotation names.
    pub person: &'a MarkdownText,
    /// Who covers for them; none when their turns pass to the next person.
    pub cover: Option<&'a MarkdownText>,
    /// The cover has not joined the project yet, and whether `cover` is a name of theirs. The words
    /// for one without a name say it themselves (`FEED_INVITEE_UNNAMED`). Nothing pages them until
    /// they join, and whoever is away is paged meanwhile.
    pub cover_not_joined: Option<bool>,
    /// When it starts.
    pub from: DateTime<Utc>,
    /// When it ends.
    pub until: DateTime<Utc>,
}

impl std::fmt::Debug for OverrideLine<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OverrideLine")
            .field("person", &self.person)
            .field("cover", &self.cover)
            .field("from", &self.from)
            .field("until", &self.until)
            .finish_non_exhaustive()
    }
}

/// What an override does, from when to when: "@Bob covers for @Ana from ... to ...", or, with
/// nobody named to cover, "@Ana is away from ... to ..., and their turns go to the next person
/// in the rotation".
fn override_terms(line: &OverrideLine<'_>, moment: MomentText<'_>) -> MarkdownText {
    let (from, until) = (moment(line.from), moment(line.until));
    let Some(cover) = line.cover.filter(|cover| !cover.is_empty()) else {
        return md(
            &[
                "",
                " is away from ",
                " to ",
                ", and their turns go to the next person in the rotation",
            ],
            &[m(line.person), m(&from), m(&until)],
        );
    };
    let covers = md(
        &["", " covers for ", " from ", " to ", ""],
        &[m(cover), m(line.person), m(&from), m(&until)],
    );
    md(
        &["", "", ""],
        &[m(&covers), m(&until_they_join(line, cover))],
    )
}

/// Who is paged while the cover of `line` has not joined the project, after what the override does;
/// nothing for one who has.
fn until_they_join(line: &OverrideLine<'_>, cover: &MarkdownText) -> MarkdownText {
    let but = match line.cover_not_joined {
        None => return MarkdownText::default(),
        Some(true) => md(&[", but ", " hasn't joined the project yet"], &[m(cover)]),
        Some(false) => MarkdownText::default(),
    };
    md(
        &["", ", so ", " is still paged until they do"],
        &[m(&but), m(line.person)],
    )
}

/// An override added, as the policy's channels hear it. Written to follow the name of whoever
/// added it.
pub fn override_added(line: &OverrideLine<'_>, moment: MomentText<'_>) -> MarkdownText {
    md(
        &["🔁 Added an override on ", ": ", "."],
        &[m(line.policy), m(&override_terms(line, moment))],
    )
}

/// An override edited, as the policy's channels hear it: the override as it is now, said as the
/// add says it. What it was stays in the policy's feed.
pub fn override_changed(line: &OverrideLine<'_>, moment: MomentText<'_>) -> MarkdownText {
    md(
        &["✏️ Changed an override on ", ": ", "."],
        &[m(line.policy), m(&override_terms(line, moment))],
    )
}

/// An override taken back: the person covered is paged on their turns again.
pub fn override_removed(policy: &MarkdownText, person: &MarkdownText) -> MarkdownText {
    md(
        &[
            "❌ Removed an override on ",
            ": ",
            " is paged on their turns again.",
        ],
        &[m(policy), m(person)],
    )
}

/// An override taken back while another override still covers the person for part of its remaining
/// window: names who still covers them and until when (or that their turns go to the next person
/// in the rotation).
pub fn override_removed_still_covered(
    line: &OverrideLine<'_>,
    moment: MomentText<'_>,
) -> MarkdownText {
    let until = moment(line.until);
    let Some(cover) = line.cover.filter(|cover| !cover.is_empty()) else {
        return md(
            &[
                "❌ Removed an override on ",
                ": ",
                " is still away until ",
                ", and their turns go to the next person in the rotation.",
            ],
            &[m(line.policy), m(line.person), m(&until)],
        );
    };
    let covers = md(
        &[
            "❌ Removed an override on ",
            ": ",
            " still covers for ",
            " until ",
            "",
        ],
        &[m(line.policy), m(cover), m(line.person), m(&until)],
    );
    md(
        &["", "", "."],
        &[m(&covers), m(&until_they_join(line, cover))],
    )
}

/// Somebody, a team or a schedule added to a policy's escalation rules, or taken out of them, as
/// its channels hear it: who or what, and the policy - not the rule or its order, which the
/// policy's feed keeps - and `then` after it. Written to follow the name of whoever made the
/// change: "📅 @valeria added schedule **Primary** to on-call policy [Payments](…)."
/// (`policyChange`).
pub fn policy_change(
    emoji: &str,
    is_added: bool,
    what: &MarkdownText,
    policy: &MarkdownText,
    then: Option<&MarkdownText>,
) -> MarkdownText {
    let opening = format!("{emoji} {} ", if is_added { "Added" } else { "Removed" });
    let between = if is_added {
        " to on-call policy "
    } else {
        " from on-call policy "
    };
    match then.filter(|then| !then.is_empty()) {
        Some(then) => md(
            &[opening.as_str(), between, ". ", ""],
            &[m(what), m(policy), m(then)],
        ),
        None => md(&[opening.as_str(), between, "."], &[m(what), m(policy)]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use ou_model_hooks::feed::FEED_INVITEE_UNNAMED;

    #[test]
    fn a_change_to_a_policy_s_rules_names_what_and_the_policy() {
        let bob = md(&["**", "**"], &[MarkdownArg::Text("@bob")]);
        assert_eq!(
            policy_change("👨🏻‍💻", true, &bob, &payments(), None).as_str(),
            "👨🏻‍💻 Added **@bob** to on-call policy [Payments](https://x/p)."
        );
        let primary = md(
            &["schedule **", "** (next in rotation)"],
            &[MarkdownArg::Text("Primary")],
        );
        let nobody = words("⚠️ Nobody is on call in it right now.");
        assert_eq!(
            policy_change("📅", true, &primary, &payments(), Some(&nobody)).as_str(),
            "📅 Added schedule **Primary** (next in rotation) to on-call policy [Payments](https://x/p). ⚠️ Nobody is on call in it right now."
        );
        let team = md(&["team **", "**"], &[MarkdownArg::Text("SRE")]);
        assert_eq!(
            policy_change("👨🏻‍👩🏻‍👦🏻", false, &team, &payments(), Some(&words(""))).as_str(),
            "👨🏻‍👩🏻‍👦🏻 Removed team **SRE** from on-call policy [Payments](https://x/p)."
        );
    }

    fn at(hour: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 18, hour, 0, 0)
            .single()
            .unwrap_or_default()
    }

    /// A moment as these tests read it: its hour.
    fn clock(at: DateTime<Utc>) -> MarkdownText {
        words(&at.format("%H:%M").to_string())
    }

    fn payments() -> MarkdownText {
        policy("Payments", "https://x/p", None)
    }

    fn paged(name: &str) -> NextPerson {
        NextPerson::Paged(words(name))
    }

    fn not_paged(name: &str, because: NotPagedBecause) -> NotPagedPerson {
        NotPagedPerson {
            name: words(name),
            because,
        }
    }

    #[test]
    fn a_policy_is_linked_and_names_the_schedule_when_it_has_several() {
        assert_eq!(
            policy(" Payments ", "https://x/p", Some(" Primary ")).as_str(),
            "[Payments](https://x/p) (Primary)"
        );
        assert_eq!(
            policy(" ", "https://x/p", Some(" ")).as_str(),
            "[On-call policy](https://x/p)"
        );
    }

    #[test]
    fn a_hand_off_says_who_until_when_and_who_is_next() {
        let ana = words("@Ana");
        let ivy = NextPerson::NotPaged(not_paged("Ivy", NotPagedBecause::NotJoinedYet));
        let says = |until: Option<DateTime<Utc>>, next: &NextPerson, joined: bool| {
            now_on_call(&ana, &payments(), until, next, joined, &clock).into_string()
        };
        let until = Some(at(17));
        assert_eq!(
            says(until, &NextPerson::Nobody, false),
            "📞 @Ana is now on call for [Payments](https://x/p) until 17:00."
        );
        assert_eq!(
            says(until, &paged("@Bob"), false),
            "📞 @Ana is now on call for [Payments](https://x/p) until 17:00, then @Bob."
        );
        assert_eq!(
            says(None, &paged("@Bob"), true),
            "📞 @Ana has joined the project and is now on call for [Payments](https://x/p). @Bob is next."
        );
        assert_eq!(
            says(until, &ivy, false),
            "📞 @Ana is now on call for [Payments](https://x/p) until 17:00, then nobody: Ivy is next but hasn't joined the project yet."
        );
    }

    #[test]
    fn who_is_next_is_said_with_when() {
        assert_eq!(
            next_on_call(
                &paged("@Bob"),
                &payments(),
                Some(at(17)),
                "Primary",
                false,
                &clock
            )
            .as_str(),
            "➡️ @Bob is next on call for [Payments](https://x/p), from 17:00."
        );
        let gone = NextPerson::NotPaged(NotPagedPerson::default());
        assert_eq!(
            next_on_call(&gone, &payments(), Some(at(17)), "Primary", false, &clock).as_str(),
            "⚠️ Nobody will be paged for [Payments](https://x/p) through schedule Primary from 17:00: the next person isn't a member of the project."
        );
    }

    #[test]
    fn a_gap_says_until_when_and_why() {
        let nobody = |next: &NextPerson, from: Option<DateTime<Utc>>| {
            nobody_on_call(&payments(), next, from, &clock).into_string()
        };
        assert_eq!(
            nobody(&paged("@Bob"), Some(at(17))),
            "⚠️ Nobody is on call for [Payments](https://x/p) until 17:00, when @Bob takes over."
        );
        assert_eq!(
            nobody(&NextPerson::Nobody, None),
            "⚠️ Nobody is on call for [Payments](https://x/p), and no later shift is scheduled."
        );
        assert_eq!(
            nobody_paged(
                &payments(),
                "Primary",
                &not_paged("Ivy", NotPagedBecause::NotJoinedYet),
                Some(at(17)),
                &paged("@Bob"),
                &clock
            )
            .as_str(),
            "⚠️ Nobody is paged for [Payments](https://x/p) through schedule Primary until 17:00, when @Bob takes over: Ivy is on call but hasn't joined the project yet."
        );
    }

    #[test]
    fn off_hours_are_no_gap_and_say_when_pages_go_out() {
        assert_eq!(
            off_hours(&payments(), Some(at(8)), &paged("@Ana"), &clock).as_str(),
            "🌙 Off hours for [Payments](https://x/p) until 08:00, when @Ana takes over. Pages that reach nobody wait until then."
        );
        assert_eq!(
            off_hours(&payments(), None, &NextPerson::Nobody, &clock).as_str(),
            "🌙 Off hours for [Payments](https://x/p). Pages that reach nobody wait for the on-call hours."
        );
    }

    #[test]
    fn off_hours_that_end_with_nobody_on_call_say_so_and_until_when() {
        let ivy = NextPerson::NotPaged(not_paged("Ivy", NotPagedBecause::NotJoinedYet));
        let says = |next: &NextPerson, from: Option<DateTime<Utc>>| {
            off_hours_before_a_gap(&payments(), at(8), next, from, &clock).into_string()
        };
        assert_eq!(
            says(&paged("@Ana"), Some(at(17))),
            "🌙 Off hours for [Payments](https://x/p) until 08:00. ⚠️ Nobody is on call from then until 17:00, when @Ana takes over."
        );
        assert_eq!(
            says(&NextPerson::Nobody, None),
            "🌙 Off hours for [Payments](https://x/p) until 08:00. ⚠️ Nobody is on call from then on, and no later shift is scheduled."
        );
        assert_eq!(
            says(&ivy, Some(at(17))),
            "🌙 Off hours for [Payments](https://x/p) until 08:00. ⚠️ Nobody is on call from then on, and nobody will be paged from 17:00 either: Ivy is next but hasn't joined the project yet."
        );
        // Whoever takes over has no name to say.
        assert_eq!(
            says(&paged(""), Some(at(17))),
            "🌙 Off hours for [Payments](https://x/p) until 08:00. ⚠️ Nobody is on call from then until 17:00."
        );
    }

    #[test]
    fn an_override_says_who_covers_for_whom() {
        let (ana, bob) = (words("@Ana"), words("@Bob"));
        let line = OverrideLine {
            policy: &payments(),
            person: &ana,
            cover: Some(&bob),
            cover_not_joined: None,
            from: at(9),
            until: at(17),
        };
        assert_eq!(
            override_added(&line, &clock).as_str(),
            "🔁 Added an override on [Payments](https://x/p): @Bob covers for @Ana from 09:00 to 17:00."
        );
        assert_eq!(
            override_changed(&OverrideLine { cover: None, ..line }, &clock).as_str(),
            "✏️ Changed an override on [Payments](https://x/p): @Ana is away from 09:00 to 17:00, and their turns go to the next person in the rotation."
        );
        assert_eq!(
            override_added(&OverrideLine { cover_not_joined: Some(true), ..line }, &clock).as_str(),
            "🔁 Added an override on [Payments](https://x/p): @Bob covers for @Ana from 09:00 to 17:00, but @Bob hasn't joined the project yet, so @Ana is still paged until they do."
        );
        // Their invitation has no name for them.
        let nameless = words(FEED_INVITEE_UNNAMED);
        let unnamed = OverrideLine {
            cover: Some(&nameless),
            cover_not_joined: Some(false),
            ..line
        };
        assert_eq!(
            override_added(&unnamed, &clock).as_str(),
            "🔁 Added an override on [Payments](https://x/p): someone who hasn't joined the project yet covers for @Ana from 09:00 to 17:00, so @Ana is still paged until they do."
        );
        assert_eq!(
            override_removed(&payments(), &ana).as_str(),
            "❌ Removed an override on [Payments](https://x/p): @Ana is paged on their turns again."
        );
        assert_eq!(
            override_removed_still_covered(&line, &clock).as_str(),
            "❌ Removed an override on [Payments](https://x/p): @Bob still covers for @Ana until 17:00."
        );
        assert_eq!(
            override_removed_still_covered(&OverrideLine { cover: None, ..line }, &clock).as_str(),
            "❌ Removed an override on [Payments](https://x/p): @Ana is still away until 17:00, and their turns go to the next person in the rotation."
        );
        assert_eq!(
            override_removed_still_covered(
                &OverrideLine {
                    cover_not_joined: Some(true),
                    ..line
                },
                &clock
            )
            .as_str(),
            "❌ Removed an override on [Payments](https://x/p): @Bob still covers for @Ana until 17:00, but @Bob hasn't joined the project yet, so @Ana is still paged until they do."
        );
    }

    #[test]
    fn whoever_stays_on_call_is_said_with_who_was_to_cover_for_them() {
        let ana = words("@Ana");
        let says = |until| still_on_call(&ana, &payments(), until, &clock).into_string();
        assert_eq!(
            says(Some(at(17))),
            "📞 @Ana is still on call for [Payments](https://x/p) until 17:00."
        );
        assert_eq!(
            says(None),
            "📞 @Ana is still on call for [Payments](https://x/p)."
        );
        let why = |name: &str, because| {
            let cover = AbsentCover {
                name: name.to_string(),
                because,
                until: at(12),
                is_news: true,
            };
            why_not_covered(&ana, &cover, &clock).into_string()
        };
        assert_eq!(
            why("Ivy", NotPagedBecause::NotJoinedYet),
            "**Ivy** was to cover for @Ana until 12:00, but hasn't joined the project yet."
        );
        assert_eq!(
            why("Ivy", NotPagedBecause::NotAMember),
            "**Ivy** was to cover for @Ana until 12:00, but isn't a member of the project."
        );
        assert_eq!(
            why("", NotPagedBecause::NotJoinedYet),
            "Whoever was to cover for @Ana until 12:00 hasn't joined the project yet."
        );
        // A name is text, whatever it holds.
        assert_eq!(
            why("[Ivy](https://x)", NotPagedBecause::NotAMember),
            r"**\[Ivy\](https://x)** was to cover for @Ana until 12:00, but isn't a member of the project."
        );
    }
}
