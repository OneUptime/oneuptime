//! An on-call run as its chat message tells it (Node's `OnCallPolicyRun`).

use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::OnCallRunEnding;

/// How a run stands (`OnCallPolicyRunOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RunOutcome {
    /// It pages nobody yet: it waits for its hours, or for OneUptime AI.
    Waiting,
    Paging,
    /// Somebody it paged acknowledged.
    Acknowledged,
    /// Somebody it paged answered, about a record that was somebody else's already.
    PageAnswered,
    /// Its record was acknowledged or resolved another way.
    RecordHandled,
    /// The same, before it had paged anybody.
    HandledWhileWaiting,
    /// Its record was deleted, and the run with it.
    RecordDeleted,
    PolicyArchived,
    /// It paged everybody it could, and nobody acknowledged.
    NobodyAcknowledged,
    /// Nobody it paged answered, and somebody else is on the record already.
    NobodyAnswered,
    NobodyReached,
    /// Everybody it paged escalated the page.
    EverybodyPassedOn,
    Failed,
}

/// The endings, each with its name in the kept message.
const ENDINGS: [(RunOutcome, &str); 11] = [
    (RunOutcome::Acknowledged, "Acknowledged"),
    (RunOutcome::PageAnswered, "PageAnswered"),
    (RunOutcome::RecordHandled, "RecordHandled"),
    (RunOutcome::HandledWhileWaiting, "HandledWhileWaiting"),
    (RunOutcome::RecordDeleted, "RecordDeleted"),
    (RunOutcome::PolicyArchived, "PolicyArchived"),
    (RunOutcome::NobodyAcknowledged, "NobodyAcknowledged"),
    (RunOutcome::NobodyAnswered, "NobodyAnswered"),
    (RunOutcome::NobodyReached, "NobodyReached"),
    (RunOutcome::EverybodyPassedOn, "EverybodyPassedOn"),
    (RunOutcome::Failed, "Failed"),
];

impl RunOutcome {
    /// Its name as an ending; none for a run that goes on.
    pub(super) fn ending_name(self) -> Option<&'static str> {
        ENDINGS
            .iter()
            .find(|(outcome, _)| *outcome == self)
            .map(|(_, name)| *name)
    }

    /// The ending `name` names.
    pub(super) fn ending_from(name: &str) -> Option<Self> {
        ENDINGS
            .iter()
            .find(|(_, known)| *known == name)
            .map(|(outcome, _)| *outcome)
    }

    /// Whether the run is over without anybody it paged who could still take the record: whether
    /// somebody has to depends on who else is on it.
    pub(super) const fn leaves_nobody(self) -> bool {
        matches!(
            self,
            Self::NobodyReached | Self::EverybodyPassedOn | Self::PolicyArchived | Self::Failed
        )
    }
}

/// What became of the record of a run, whoever its other runs page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RecordTaken {
    Acknowledged {
        /// By whom, where that is known.
        by: Option<String>,
    },
    Resolved,
}

/// Another run that pages about the record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OtherRun {
    pub(super) pager: RunPager,
    /// Who has its page now; nobody, where it has reached nobody yet.
    pub(super) people: Vec<String>,
}

/// Who is on the record of a run beside the people of the run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct BesideRun {
    pub(super) taken: Option<RecordTaken>,
    /// The other runs that page people now who can take it.
    pub(super) paging: Vec<OtherRun>,
    /// Another one waits for its hours, or for OneUptime AI, before it does.
    pub(super) is_one_waiting: bool,
    /// Another one paged somebody, now or before.
    pub(super) has_paged_somebody: bool,
}

/// Who or what pages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RunPager {
    Policy { name: String, url: String },
    Workflow { name: String, url: Option<String> },
    Person { name: String },
    Product,
}

/// What a waiting run waits for, where its message says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RunWait {
    WorkingHours,
    OnCallHours,
}

/// Whose page reaches somebody already, so that this run sent them none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PagedBy {
    /// A policy, or a person who paged them.
    Named(String),
    Workflow(String),
    UnnamedPolicy,
    Unknown,
}

/// Somebody the run paged, once however often.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct PagedPerson {
    pub(super) name: String,
    /// The pages that went out to them.
    pub(super) times_paged: i64,
    /// Another is still going out.
    pub(super) is_being_paged: bool,
    pub(super) acknowledged: bool,
    /// They could not take it, and escalated it.
    pub(super) passed_on: bool,
    pub(super) already_paged_by: Vec<PagedBy>,
    /// What reached them: "SMS", "call", "email".
    pub(super) methods: Vec<&'static str>,
    /// Whose place they took.
    pub(super) covering_for: Vec<String>,
    /// The schedules they are the backup in.
    pub(super) next_in_rotation_of: Vec<String>,
    /// The teams they were paged through.
    pub(super) teams: Vec<String>,
}

/// A level that paged nobody, and the level paged at once in its place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SkippedLevel {
    pub(super) level: String,
    pub(super) moved_on_to: Option<String>,
}

/// Somebody, or something, the run could page nobody through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum NotPaged {
    Away {
        name: String,
        until: DateTime<Utc>,
    },
    /// With why, where it is known: "not a member of this project".
    Skipped {
        name: String,
        reason: Option<String>,
    },
    /// Their page went wrong.
    Failed {
        name: String,
        reason: Option<String>,
    },
    NobodyNext {
        schedule: String,
    },
    NobodyOnCall {
        schedule: String,
    },
    EmptyTeam {
        team: String,
    },
    EmptyLevel(SkippedLevel),
}

/// A run, read for its message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OnCallRun {
    /// Whether there is anything to tell yet.
    pub(super) has_started: bool,
    pub(super) outcome: RunOutcome,
    /// The state its record is in, or what went wrong.
    pub(super) outcome_detail: Option<String>,
    pub(super) pager: RunPager,
    /// Its own page in the Dashboard.
    pub(super) url: String,
    /// What the person who paged wrote.
    pub(super) page_message: Option<String>,
    /// "Incident INC-8".
    pub(super) record_label: String,
    pub(super) record_url: String,
    pub(super) record_title: String,
    /// "incident".
    pub(super) record_noun: &'static str,
    pub(super) wait: Option<RunWait>,
    pub(super) paging_starts_at: Option<DateTime<Utc>>,
    /// Why it started before the hours it waited for.
    pub(super) started_early_reason: Option<String>,
    /// Which time its policy pages again, from 1; 0 for a first page.
    pub(super) page_again_number: i64,
    /// Its people are kept informed, and take nothing on.
    pub(super) is_observer_page: bool,
    pub(super) acknowledged_by: Option<String>,
    /// The level it is on: "Second shift (Level 2 of 3)".
    pub(super) level: Option<String>,
    pub(super) next_level: Option<String>,
    pub(super) escalates_after_minutes: i64,
    /// When the level's wait is over.
    pub(super) next_step_at: Option<DateTime<Utc>>,
    /// Which pass over the policy it is, from 0.
    pub(super) repeat_number: i64,
    pub(super) repeats_allowed: i64,
    /// In the order they were first paged.
    pub(super) paged: Vec<PagedPerson>,
    pub(super) not_paged: Vec<NotPaged>,
    /// The first level that reached nobody, once it is over, and why.
    pub(super) level_without_reach: Option<(SkippedLevel, Vec<NotPaged>)>,
    /// Read only of a run that [leaves nobody](RunOutcome::leaves_nobody).
    pub(super) beside: BesideRun,
}

impl OnCallRun {
    /// How it ended, as its messages told it first: its record goes on after it, and "moved to
    /// Acknowledged, so the policy stopped paging" does not become "moved to Resolved". None while
    /// the run goes on.
    pub(super) fn keep_ending(
        &mut self,
        told_as: Option<&OnCallRunEnding>,
    ) -> Option<OnCallRunEnding> {
        let ending = self.outcome.ending_name()?;
        if let Some(told) = told_as {
            if let Some(outcome) = RunOutcome::ending_from(&told.outcome) {
                self.outcome = outcome;
                self.outcome_detail = told.detail.clone();
                return Some(told.clone());
            }
        }
        Some(OnCallRunEnding {
            outcome: ending.to_string(),
            detail: self.outcome_detail.clone(),
        })
    }
}
