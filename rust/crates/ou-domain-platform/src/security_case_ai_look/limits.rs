//! What OneUptime AI may do on a security case (`Types/SecurityCase/SecurityCaseAi.ts`): each
//! kind of action the project sets under Security Events, AI, Settings is off, asked first or done
//! on its own, and what no setting changes: an incident and a rule's exception are always asked,
//! and blocks at the edge until somebody vouched for them.

use chrono::{DateTime, Utc};
use serde_json::Value;

/// A word of the case's records, whose name here is what is stored.
pub(crate) trait StoredWord: Sized {
    /// The one stored as `word`.
    fn parse(word: &str) -> Option<Self>;
}

macro_rules! words {
    ($(#[$doc:meta])* $name:ident { $($(#[$variant_doc:meta])* $variant:ident,)* }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
        pub(crate) enum $name {
            $($(#[$variant_doc])* $variant,)*
        }

        impl $name {
            /// As it is stored.
            pub(crate) const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => stringify!($variant),)*
                }
            }
        }

        impl StoredWord for $name {
            fn parse(word: &str) -> Option<Self> {
                [$(Self::$variant,)*]
                    .into_iter()
                    .find(|one| one.as_str() == word)
            }
        }
    };
}

words! {
    /// A kind of action the project sets (`SecurityCaseAiArea`).
    Area {
        /// Take the case, set its priority, tick steps off, move it to Contained.
        Case,
        /// Block an address at the edge.
        Edge,
        /// Suspend a user or end their sessions.
        Accounts,
        /// Contain a host.
        Hosts,
        /// Ask Fix With AI for a pull request.
        Code,
        /// Close the case, and what follows a close.
        Close,
    }
}

words! {
    /// What a project lets OneUptime AI do of one kind (`SecurityCaseAiMode`).
    Mode {
        /// It leaves such a step to a person.
        Off,
        /// It asks a person first.
        Ask,
        /// It does it, and says so.
        OnItsOwn,
    }
}

words! {
    /// What OneUptime AI does on a case (`SecurityCaseAiActionKind`).
    ActionKind {
        /// The case is OneUptime AI's to work.
        TakeCase,
        /// The priority its triage suggested.
        SetPriority,
        /// A judgement, with the evidence that settles it.
        MarkStepDone,
        /// Every step that contains the threat is verified.
        MarkContained,
        /// An address, at the edge, for a day.
        BlockAddress,
        /// A user suspended or signed out.
        ContainAccount,
        /// A host taken off the network.
        ContainHost,
        /// An incident, which pages people.
        DeclareIncident,
        /// Fix With AI's pull request.
        RequestCodeFix,
        /// Closed with a verdict and a report.
        CloseCase,
        /// The blocks of a case that was no threat.
        LiftBlock,
        /// An exception for the rule of a case that was no threat.
        OfferRuleException,
        /// A step that is a person's.
        StepForPeople,
        /// OneUptime AI stopped working the case.
        HandToPeople,
    }
}

words! {
    /// What became of an action (`SecurityCaseAiActionStatus`).
    ActionStatus {
        /// Started, and not finished.
        Doing,
        /// Done.
        Done,
        /// Waiting for a person's answer.
        Asked,
        /// A person turned it down.
        Declined,
        /// OneUptime AI would not do it.
        Left,
        /// It did not work.
        Failed,
        /// A person took it back.
        Undone,
    }
}

words! {
    /// Why an action is as it is (`SecurityCaseAiActionReason`).
    ActionReason {
        /// The setting lets OneUptime AI do it.
        OnItsOwn,
        /// A person approved it.
        Approved,
        /// The setting asks first.
        SettingAsks,
        /// This kind is always asked.
        AlwaysAsks,
        /// Nobody has vouched for blocks at the edge yet.
        EdgeNotCleared,
        /// The setting is off.
        SettingOff,
        /// OneUptime has no way to do it.
        NoWayToDoIt,
        /// The evidence does not settle it.
        NeedsJudgement,
        /// The fix only looks done.
        FixLooksDone,
        /// OneUptime cannot check the fix.
        FixNotChecked,
        /// What it would act on is protected.
        ProtectedTarget,
        /// A block holds the address already.
        AlreadyBlocked,
        /// Nothing enforces the project's blocklist.
        NoBlockDestination,
        /// No request of the case threw an exception.
        NothingToFixInCode,
        /// Security Events is off on this server.
        ProductOff,
        /// The person it would act on was erased from Security Events, on request.
        PersonErased,
        /// The engine could not do it.
        EngineFailed,
        /// A person took it back.
        UndoneByPerson,
        /// A person turned it down.
        DeclinedByPerson,
        /// The case was handed over.
        HandedOff,
    }
}

words! {
    /// Why a case is handed to people (`SecurityCaseHandOffReason`).
    HandOffReason {
        /// The case's data held text written to steer an AI.
        SteeringText,
        /// The case is at the project's most urgent priority.
        HighestPriority,
        /// What the next step acts on is protected.
        ProtectedTarget,
        /// OneUptime AI acted on its own as often as it may in an hour.
        BreakerTripped,
        /// AI is off for the project or for its cases.
        AiOff,
        /// No LLM provider.
        NoLlmProvider,
        /// No credits, or a daily limit reached.
        OutOfCredits,
        /// Security Events is off on this server.
        ProductOff,
        /// The triage does not read the case as real, nor as no threat.
        NotLikelyMalicious,
        /// A step it took does not hold.
        DidNotHold,
        /// A step it started failed.
        StepFailed,
        /// A person turned a step down, or took one back.
        Declined,
        /// What is left is a person's to do.
        OnlyPeopleCanDo,
        /// It could not tell what to do next.
        CannotTell,
    }
}

impl Area {
    /// The project's column the kind is set in (`SECURITY_CASE_AI_MODE_COLUMNS`).
    pub(crate) const fn column(self) -> &'static str {
        match self {
            Self::Case => "securityCaseAiCaseMode",
            Self::Edge => "securityCaseAiEdgeMode",
            Self::Accounts => "securityCaseAiAccountsMode",
            Self::Hosts => "securityCaseAiHostsMode",
            Self::Code => "securityCaseAiCodeMode",
            Self::Close => "securityCaseAiCloseMode",
        }
    }
}

impl Mode {
    /// A mode as it is stored; one that does not read is off: a doubt falls to a person.
    pub(crate) fn read(stored: Option<&str>) -> Self {
        stored.and_then(Self::parse).unwrap_or(Self::Off)
    }
}

impl ActionKind {
    /// The kind of action it is set under; none for what no setting covers
    /// (`SECURITY_CASE_AI_ACTION_AREAS`).
    pub(crate) const fn area(self) -> Option<Area> {
        match self {
            Self::TakeCase
            | Self::SetPriority
            | Self::MarkStepDone
            | Self::MarkContained
            | Self::DeclareIncident => Some(Area::Case),
            Self::BlockAddress => Some(Area::Edge),
            Self::ContainAccount => Some(Area::Accounts),
            Self::ContainHost => Some(Area::Hosts),
            Self::RequestCodeFix => Some(Area::Code),
            Self::CloseCase | Self::LiftBlock | Self::OfferRuleException => Some(Area::Close),
            Self::StepForPeople | Self::HandToPeople => None,
        }
    }

    /// Whether it is asked whatever the setting says: an incident pages people, and an exception
    /// changes what a rule sees (`SECURITY_CASE_AI_ALWAYS_ASKS`).
    const fn always_asks(self) -> bool {
        matches!(self, Self::DeclareIncident | Self::OfferRuleException)
    }
}

/// What the project lets OneUptime AI do on its cases (`SecurityCaseAiLimits`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Limits {
    /// Whether OneUptime AI works the project's cases at all.
    pub(crate) is_on: bool,
    /// The mode of each kind, as [`Area`] lists them.
    modes: [Mode; 6],
    /// Who let a kind run on its own, and when, as the project stores it.
    stamps: Value,
}

impl Limits {
    /// The limits a project's columns say, each read by `column`.
    pub(crate) fn read(
        is_on: bool,
        column: impl Fn(&'static str) -> Option<String>,
        stamps: Option<Value>,
    ) -> Self {
        let areas = [
            Area::Case,
            Area::Edge,
            Area::Accounts,
            Area::Hosts,
            Area::Code,
            Area::Close,
        ];
        Self {
            is_on,
            modes: areas.map(|area| Mode::read(column(area.column()).as_deref())),
            stamps: stamps.unwrap_or(Value::Null),
        }
    }

    /// The mode of `area`.
    pub(crate) const fn mode(&self, area: Area) -> Mode {
        self.modes[area as usize]
    }

    /// Who let `area` run on its own and when; none when nobody did, or it does not read
    /// (`readSecurityCaseAiOnItsOwnStamps`).
    pub(crate) fn stamp(&self, area: Area) -> Option<OnItsOwnStamp> {
        let stamp = self.stamps.get(area.as_str())?;
        let at = stamp.get("at").and_then(Value::as_str)?;
        DateTime::parse_from_rfc3339(at).ok()?;
        Some(OnItsOwnStamp {
            by_user_id: stamp
                .get("byUserId")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_string),
            at: at.to_string(),
        })
    }
}

/// Who let a kind of containment run without asking, and when (`SecurityCaseAiOnItsOwnStamp`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OnItsOwnStamp {
    /// The person.
    pub(crate) by_user_id: Option<String>,
    /// When, as it is stored.
    pub(crate) at: String,
}

/// What the settings say of one action (`SecurityCaseAiDecisionKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Decision {
    /// Do it.
    Do,
    /// Ask a person.
    Ask,
    /// Leave it to a person.
    Leave,
}

/// A decision, why, and the mode it was made under (`SecurityCaseAiDecision`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Decided {
    /// What to do.
    pub(crate) decision: Decision,
    /// Why.
    pub(crate) reason: ActionReason,
    /// The mode of its kind; none for what no setting covers.
    pub(crate) mode: Option<Mode>,
}

/// What the project's settings say of `kind`: do it, ask, or leave it to a person
/// (`decideSecurityCaseAiAction`). Blocks at the edge run on their own only once a Project Owner
/// or a Project Admin confirmed it, or the Scanners policy finished its trial.
pub(crate) fn decide(kind: ActionKind, limits: &Limits, has_finished_trial: bool) -> Decided {
    let Some(area) = kind.area() else {
        return Decided {
            decision: Decision::Leave,
            reason: ActionReason::NoWayToDoIt,
            mode: None,
        };
    };
    let mode = limits.mode(area);
    let (decision, reason) = match mode {
        Mode::Off => (Decision::Leave, ActionReason::SettingOff),
        Mode::Ask => (Decision::Ask, ActionReason::SettingAsks),
        Mode::OnItsOwn if kind.always_asks() => (Decision::Ask, ActionReason::AlwaysAsks),
        Mode::OnItsOwn
            if area == Area::Edge && !has_finished_trial && limits.stamp(area).is_none() =>
        {
            (Decision::Ask, ActionReason::EdgeNotCleared)
        }
        Mode::OnItsOwn => (Decision::Do, ActionReason::OnItsOwn),
    };
    Decided {
        decision,
        reason,
        mode: Some(mode),
    }
}

/// How many actions on its own OneUptime AI takes in an hour across a project's cases
/// (`SECURITY_CASE_AI_ACTIONS_ON_ITS_OWN_PER_HOUR`).
pub(crate) const ACTIONS_ON_ITS_OWN_PER_HOUR: i64 = 10;

/// How long a case's detection stays quiet before OneUptime AI closes it
/// (`SECURITY_CASE_AI_QUIET_WINDOW_HOURS`).
pub(crate) const QUIET_WINDOW_HOURS: i64 = 24;

/// The step a change of the case's priority is kept under: the Response Plan has none
/// (`SECURITY_CASE_AI_PRIORITY_STEP_KEY`).
pub(crate) const PRIORITY_STEP_KEY: &str = "case:priority";

/// The step a hand-over is kept under (`SECURITY_CASE_AI_HAND_OFF_STEP_KEY`).
pub(crate) const HAND_OFF_STEP_KEY: &str = "case:hand-off";

/// When the quiet window of a case ends: a day after it last fired, or opened.
pub(crate) fn quiet_until(
    last_detected_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
) -> DateTime<Utc> {
    last_detected_at.unwrap_or(created_at) + chrono::Duration::hours(QUIET_WINDOW_HOURS)
}
