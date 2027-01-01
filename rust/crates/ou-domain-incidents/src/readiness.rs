//! On-call readiness (`OnCallReadinessService`): whether each person an on-call policy pages
//! would be reached, and what to do about it when not.
//!
//! Nothing here is configured: it is worked out from whom the policies reach, the methods each
//! person verified, the rules they are paged by and how their last pages went. Everything that
//! shows readiness - the Readiness page, the chips beside a responder, the weekly digest, what
//! an administrator reads before removing somebody's method, Home's checklist, OneUptime AI as
//! it sets up paging - says what this says.

mod deliveries;
pub mod digest;
mod removal;
mod setup_reminder;

pub(crate) use deliveries::{
    refused_by_recipient, SentPage, CANNOT_BE_REACHED, JUDGED_CHANNELS, PAGES_JUDGED,
};
pub use removal::DomainPagingMethods;
pub(crate) use setup_reminder::SetupReminder;

use crate::state::{
    DomainError, OnCallScheduleRecord, OnCallStore, ProjectReadinessSettings,
    ReadinessCoverageCellRecord, ReadinessMethodRecord, TeamRecord, UserReadinessProfile,
};
use chrono::{DateTime, Utc};
use ou_notifications::paging_methods::Reach;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Whether a person on call can be paged (`ReadinessStatus`), the most broken first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Status {
    /// Nothing reaches them.
    NotReachable,
    /// Something does, but not as the policies assume.
    PartiallyReady,
    /// They are paged as they asked to be.
    Ready,
}

/// How the policies reach a person (`ResponderSource`), in the order it is said.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum ReachedVia {
    /// An escalation rule names them.
    Direct,
    /// It names a team of theirs.
    Team,
    /// It names a schedule with them on a layer.
    Schedule,
    /// An override that has not ended sends somebody's pages to them.
    Override,
}

/// Whether a person is in the project (`ProjectMembership`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Standing {
    /// They accepted an invitation to one of its teams.
    #[default]
    Member,
    /// They were invited, and have not accepted.
    Invited,
    /// Neither: they left, or were never in it.
    NotAMember,
}

/// A method that a rule of somebody's names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleMethod {
    /// Its channel, by the name that [`ReadinessMethodRecord::method_type`] gives it.
    pub channel: &'static str,
    pub method_id: String,
}

/// What a person's readiness is worked out from.
#[derive(Debug, Clone, Default)]
pub struct ReadinessFacts {
    /// Who they are, their methods and the rules they are paged by.
    pub profile: UserReadinessProfile,
    /// Whether they are in the project.
    pub standing: Standing,
    /// The methods none of whose last pages arrived, by id, each with the codes it was refused
    /// with, the latest first.
    pub undelivered: HashMap<String, Vec<String>>,
    /// Which of their custom channels page everyone, by id.
    pub paging_everyone: HashSet<String>,
    /// The methods that their rules name, by the type and the severity of the rules. Rules that
    /// it does not say this of - those of a store in memory, which keeps none - can page them.
    pub rule_methods: HashMap<(String, String), Vec<RuleMethod>>,
}

/// Whether a page of one kind and severity goes out by a rule of the person's
/// (`ReadinessCoverageCell`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Coverage {
    pub rule_type: String,
    pub severity_id: Option<String>,
    pub severity_name: Option<String>,
    /// Whether a rule of theirs for it can page them now.
    pub has_rule: bool,
    /// Whether they chose not to get it.
    pub is_opt_out: bool,
    /// Whether they have rules for it and none of them can page them now.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub has_unusable_rule: bool,
    /// The channels, now off, that those rules go through.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub channels_off: Vec<String>,
    /// What else those rules go to.
    #[serde(skip)]
    gone: BTreeSet<Gone>,
}

/// What a rule goes to that nothing is sent to any more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Gone {
    Device,
    CustomChannel,
    Method,
}

impl Gone {
    const ALL: [Self; 3] = [Self::Device, Self::CustomChannel, Self::Method];

    const fn as_said(self) -> &'static str {
        match self {
            Self::Device => "a push device that no longer receives notifications",
            Self::CustomChannel => "a custom channel that was removed or is switched off",
            Self::Method => "a method that was removed or is not verified",
        }
    }
}

impl Coverage {
    /// How `cell` is covered: by a rule only while a method that it names can be used. A rule on
    /// a channel that is off counts for more than an opt-out beside it, as it does for a page.
    fn of(
        cell: &ReadinessCoverageCellRecord,
        facts: &ReadinessFacts,
        methods: &Methods<'_>,
    ) -> Self {
        let severity = cell.severity_id.clone().unwrap_or_default();
        let named = facts.rule_methods.get(&(cell.rule_type.clone(), severity));
        let unusable = named.filter(|named| {
            let is_usable = |method: &RuleMethod| methods.usable.iter().any(|m| is_it(m, method));
            cell.has_rule && !named.iter().any(is_usable)
        });
        let (mut channels_off, mut gone) = (Vec::new(), BTreeSet::new());
        for method in unusable.into_iter().flatten() {
            let channel = method.channel.to_string();
            if methods.verified.iter().any(|m| is_it(m, method)) {
                if !channels_off.contains(&channel) {
                    channels_off.push(channel);
                }
            } else {
                gone.insert(match method.channel {
                    PUSH => Gone::Device,
                    CUSTOM_CHANNEL => Gone::CustomChannel,
                    _ => Gone::Method,
                });
            }
        }
        if unusable.is_some_and(Vec::is_empty) {
            gone.insert(Gone::Method);
        }
        let is_opt_out = cell.is_opt_out && channels_off.is_empty();
        Self {
            rule_type: cell.rule_type.clone(),
            severity_id: cell.severity_id.clone(),
            severity_name: cell.severity_name.clone(),
            has_rule: cell.has_rule && unusable.is_none(),
            is_opt_out,
            has_unusable_rule: unusable.is_some() && !is_opt_out,
            channels_off,
            gone,
        }
    }

    /// Whether no rule of theirs would page them, though they did not ask for that.
    fn is_gap(&self) -> bool {
        !self.has_rule && !self.is_opt_out
    }
}

/// Whether `rule` names `method`.
fn is_it(method: &ReadinessMethodRecord, rule: &RuleMethod) -> bool {
    method.method_id == rule.method_id && method.method_type == rule.channel
}

/// A team that pages a person (`ReadinessTeam`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadinessTeam {
    #[serde(rename = "_id")]
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<DateTime<Utc>>,
}

/// One person's readiness (`UserReadiness`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonReadiness {
    pub user_id: String,
    pub user_name: String,
    pub user_email: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_profile_picture_id: Option<String>,
    pub status: Status,
    pub methods: Vec<ReadinessMethodRecord>,
    pub coverage: Vec<Coverage>,
    /// What is missing, each a sentence somebody can act on.
    pub reasons: Vec<String>,
    /// Whether the project asks people on call for a phone method and they have none.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_missing_phone_method: bool,
    pub reached_via: Vec<ReachedVia>,
    pub teams: Vec<ReadinessTeam>,
}

impl PersonReadiness {
    /// Whether a severity could page them that no rule of theirs covers.
    fn has_gaps(&self) -> bool {
        self.coverage.iter().any(Coverage::is_gap)
    }

    /// Whether the last pages to a method of theirs did not arrive.
    fn has_undelivered_methods(&self) -> bool {
        self.methods.iter().any(|method| method.is_undelivered)
    }
}

/// The readiness of everybody one policy, or every policy of a project, can page
/// (`ReadinessSummary`), the most broken first.
#[derive(Debug, Clone)]
pub struct ReadinessSummary {
    pub project_id: String,
    pub on_call_duty_policy_id: Option<String>,
    /// Whether a page no rule covers goes out by another method of the person's.
    pub is_fallback_enabled: bool,
    pub people: Vec<PersonReadiness>,
}

impl ReadinessSummary {
    /// How many people are `status`.
    pub fn count(&self, status: Status) -> usize {
        self.people
            .iter()
            .filter(|person| person.status == status)
            .count()
    }
}

/// What pages a person: a rule type and what is paged by it, as a sentence names several.
const PAGED_FOR: [(&str, &str); 4] = [
    ("When incident on-call policy is executed", "incidents"),
    (
        "When incident episode on-call policy is executed",
        "incident episodes",
    ),
    ("When alert on-call policy is executed", "alerts"),
    (
        "When alert episode on-call policy is executed",
        "alert episodes",
    ),
];

/// The channels that cost nothing, in the order the fallback sends on all of them, and those
/// it tries one after another when a person has none of them (`describeFallbackChannels`).
const FREE_CHANNELS: [&str; 6] = [
    PUSH,
    "Email",
    "Slack",
    "Microsoft Teams",
    "Mattermost",
    CUSTOM_CHANNEL,
];
const LAST_CHANNELS: [&str; 5] = ["SMS", "Call", "WhatsApp", "Telegram", "Webhook"];

const PUSH: &str = "Push";
const CUSTOM_CHANNEL: &str = "Custom Channel";

/// The channels that are a phone number's (`PHONE_PAGING_CHANNELS`).
const PHONE_CHANNELS: [&str; 3] = ["SMS", "Call", "WhatsApp"];

/// Somebody who left, and is still on a rule, a layer or an override
/// (`NOT_A_PROJECT_MEMBER_READINESS_REASONS`).
pub(crate) const NOT_A_MEMBER: [&str; 2] = [
    "No longer a member of this project - cannot be paged",
    "Remove them from this policy's escalation rules, schedules and overrides, or invite them back to the project",
];

/// Somebody who has not joined yet (`INVITATION_NOT_ACCEPTED_READINESS_REASONS`).
pub(crate) const NOT_JOINED: [&str; 2] = [
    "Has not accepted the invitation to this project - cannot be paged",
    "Ask them to accept their invitation, or remove them from this policy's escalation rules, schedules and overrides",
];

/// Somebody whose verified methods are all on channels that are off.
pub(crate) const NONE_IS_USABLE: &str = "No usable notification method - cannot be paged";

/// Somebody without the phone method their project asks for
/// (`PHONE_METHOD_REQUIRED_READINESS_REASON`).
const PHONE_REQUIRED: &str = "No verified phone method (SMS, phone call or WhatsApp) - this project asks everyone on call to add one";

/// Push notifications off for the whole server (`PUSH_TURNED_OFF_READINESS_CLAUSE`).
const PUSH_IS_OFF: &str = "push notifications are turned off on this server - a server admin can turn them on in the Admin Dashboard, under Settings > Push Notifications";

/// Who can turn a channel of the project on, and where (`getWhoCanTurnOnClause`).
fn who_can_turn_on(channels: usize) -> String {
    let them = if channels == 1 { "it" } else { "them" };
    format!("a Project Owner, a Billing Admin or someone with Manage Billing can turn {them} on in Project Settings > Notifications > Notification Channels")
}

/// Whether a page can go out on `channel` here (`isChannelEnabled`).
pub(crate) fn is_channel_on(channel: &str, settings: &ProjectReadinessSettings) -> bool {
    match channel {
        "SMS" => settings.enable_sms_notifications,
        "Call" => settings.enable_call_notifications,
        "WhatsApp" => settings.enable_whatsapp_notifications,
        "Telegram" => settings.enable_telegram_notifications,
        PUSH => !settings.is_push_turned_off_on_server,
        _ => true,
    }
}

/// Who can turn on `channels`, which are off, and where: a sentence for the project's and one
/// for push.
pub(crate) fn who_turns_on(channels: &[&str]) -> Vec<String> {
    let of_project: Vec<&str> = channels
        .iter()
        .copied()
        .filter(|channel| ![PUSH, CUSTOM_CHANNEL].contains(channel))
        .collect();
    let project = (!of_project.is_empty()).then(|| {
        format!(
            "This project has {} switched off - {}",
            of_project.join(", "),
            who_can_turn_on(of_project.len())
        )
    });
    let push = channels
        .contains(&PUSH)
        .then(|| format!("No push goes out: {PUSH_IS_OFF}"));
    project.into_iter().chain(push).collect()
}

/// `names`, each once, in order.
fn distinct<'a>(names: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let mut seen = Vec::new();
    for name in names {
        if !seen.contains(&name) {
            seen.push(name);
        }
    }
    seen
}

/// What a person's methods come to.
struct Methods<'a> {
    all: &'a [ReadinessMethodRecord],
    /// Those a page may go to: verified, or used unverified because an admin added them.
    verified: Vec<&'a ReadinessMethodRecord>,
    /// Those of them on a channel that is on.
    usable: Vec<&'a ReadinessMethodRecord>,
    /// The usable ones whose last pages were not all lost: what a page reaches them by.
    reaching: Vec<&'a ReadinessMethodRecord>,
    /// A sentence for each usable one none of whose last pages arrived.
    undelivered: Vec<String>,
}

impl<'a> Methods<'a> {
    fn of(facts: &'a ReadinessFacts, settings: &ProjectReadinessSettings) -> Self {
        let all = facts.profile.methods.as_slice();
        let verified: Vec<_> = all
            .iter()
            .filter(|method| method.is_verified || method.is_usable_unverified)
            .collect();
        let usable: Vec<_> = verified
            .iter()
            .copied()
            .filter(|method| is_channel_on(&method.method_type, settings))
            .collect();
        let reaching = usable
            .iter()
            .copied()
            .filter(|method| !facts.undelivered.contains_key(&method.method_id))
            .collect();
        let undelivered = usable
            .iter()
            .filter_map(|method| {
                let codes = facts.undelivered.get(&method.method_id)?;
                Some(deliveries::reason(
                    &method.method_type,
                    &method.masked_identifier,
                    codes,
                ))
            })
            .collect();
        Self {
            all,
            verified,
            usable,
            reaching,
            undelivered,
        }
    }

    /// Why nothing reaches them, though they have verified a method.
    fn why_none_is_usable(&self, settings: &ProjectReadinessSettings) -> Vec<String> {
        let off = distinct(
            self.verified
                .iter()
                .map(|method| method.method_type.as_str())
                .filter(|channel| !is_channel_on(channel, settings)),
        );
        let mut reasons = Vec::new();
        let every = if self.undelivered.is_empty() {
            reasons.push(NONE_IS_USABLE.to_string());
            "Every method they have verified"
        } else {
            reasons.push(deliveries::CANNOT_BE_REACHED.to_string());
            reasons.extend(self.undelivered.iter().cloned());
            if off.is_empty() {
                return reasons;
            }
            "Every other method they have verified"
        };
        let of_project: Vec<&str> = off.iter().copied().filter(|name| *name != PUSH).collect();
        let off = off.join(", ");
        let who = who_can_turn_on(of_project.len());
        reasons.push(if !off.split(", ").any(|name| name == PUSH) {
            let those = if of_project.len() == 1 {
                "that channel"
            } else {
                "those channels"
            };
            format!("{every} is on {off}, and this project has {those} switched off - {who}")
        } else if of_project.is_empty() {
            format!("{every} is on {PUSH}, and {PUSH_IS_OFF}")
        } else {
            let of_project = of_project.join(", ");
            format!("{every} is on {off}. This project has {of_project} switched off - {who} - and {PUSH_IS_OFF}")
        });
        reasons
    }

    /// Why nothing reaches them: they have verified no method.
    fn why_none_is_verified(&self) -> Vec<String> {
        let mut reasons = vec!["No verified notification method - cannot be paged".to_string()];
        if self.all.is_empty() {
            reasons.push("Ask this user to add and verify a notification method in User Settings > Notification Methods".to_string());
            return reasons;
        }
        // A push device is registered, not verified: one that is not receives no more.
        let never_verified = distinct(
            self.all
                .iter()
                .map(|method| method.method_type.as_str())
                .filter(|channel| *channel != PUSH),
        );
        if !never_verified.is_empty() {
            reasons.push(format!(
                "Added {} but never verified - unverified methods are never used",
                never_verified.join(", ")
            ));
        }
        reasons.extend(self.devices_to_register());
        reasons
    }

    /// What to do about the push devices that receive no more.
    fn devices_to_register(&self) -> Option<String> {
        let is_gone = |m: &&ReadinessMethodRecord| m.method_type == PUSH && !m.is_verified;
        match self.all.iter().filter(is_gone).count() {
            0 => None,
            1 => Some("A push device no longer receives notifications - register it again from the mobile app or browser it belongs to".to_string()),
            devices => Some(format!("{devices} push devices no longer receive notifications - register them again from the mobile app or browser they belong to")),
        }
    }

    /// The channels a page no rule covers goes out on (`describeFallbackChannels`).
    fn fallback(&self, paging_everyone: &HashSet<String>) -> Vec<&'static str> {
        let has = |channel: &str| {
            self.usable.iter().any(|method| {
                method.method_type == channel
                    && (channel != CUSTOM_CHANNEL || paging_everyone.contains(&method.method_id))
            })
        };
        let free: Vec<_> = FREE_CHANNELS.into_iter().filter(|name| has(name)).collect();
        if free.is_empty() {
            LAST_CHANNELS
                .into_iter()
                .find(|name| has(name))
                .into_iter()
                .collect()
        } else {
            free
        }
    }
}

/// The names of the severities of `cells`.
fn severities(cells: &[&Coverage]) -> String {
    let names = cells.iter().map(|cell| {
        cell.severity_name
            .as_deref()
            .filter(|name| !name.is_empty())
            .unwrap_or("this severity")
    });
    distinct(names).join(", ")
}

/// Where the rules of `cells` go, none of which can page them now.
fn where_rules_go(cells: &[&Coverage]) -> String {
    let off = distinct(
        cells
            .iter()
            .flat_map(|cell| cell.channels_off.iter().map(String::as_str)),
    );
    let mut places = match off.as_slice() {
        [] => Vec::new(),
        [one] => vec![format!("{one}, which is switched off")],
        [others @ .., last] => vec![format!(
            "{} or {last}, which are switched off",
            others.join(", ")
        )],
    };
    places.extend(
        Gone::ALL
            .into_iter()
            .filter(|gone| cells.iter().any(|cell| cell.gone.contains(gone)))
            .map(|gone| gone.as_said().to_string()),
    );
    places.join(", or to ")
}

/// What pages them no rule of theirs covers and what becomes of those pages, a sentence for each
/// kind of page, after who can turn on the channels that their rules go through.
fn uncovered(
    facts: &ReadinessFacts,
    coverage: &[Coverage],
    methods: &Methods<'_>,
    settings: &ProjectReadinessSettings,
) -> Vec<String> {
    let becomes = if !settings.is_fallback_enabled {
        "pages are dropped because on-call fallback is disabled for this project".to_string()
    } else {
        match methods.fallback(&facts.paging_everyone) {
            channels if channels.is_empty() => "pages cannot be delivered".to_string(),
            channels => format!("pages fall back to {}", channels.join(", ")),
        }
    };
    let gaps: Vec<&Coverage> = coverage.iter().filter(|cell| cell.is_gap()).collect();
    let off = gaps.iter().flat_map(|cell| &cell.channels_off);
    let mut reasons = who_turns_on(&distinct(off.map(String::as_str)));
    for (rule_type, paged_for) in PAGED_FOR {
        let of_kind = gaps.iter().filter(|cell| cell.rule_type == rule_type);
        let (unusable, without): (Vec<&Coverage>, Vec<&Coverage>) =
            of_kind.partition(|cell| cell.has_unusable_rule);
        if !without.is_empty() {
            let severities = severities(&without);
            reasons.push(format!("No rules for {severities} {paged_for} - {becomes}"));
        }
        if !unusable.is_empty() {
            let (severities, places) = (severities(&unusable), where_rules_go(&unusable));
            reasons.push(format!(
                "Every rule for {severities} {paged_for} goes to {places} - {becomes}"
            ));
        }
    }
    if gaps.iter().any(|cell| cell.gone.contains(&Gone::Device)) {
        reasons.extend(methods.devices_to_register());
    }
    reasons
}

/// A person's readiness, worked out from `facts` (`buildUserReadiness`).
pub fn assess(
    facts: &ReadinessFacts,
    settings: &ProjectReadinessSettings,
    reached_via: Vec<ReachedVia>,
    teams: Vec<ReadinessTeam>,
) -> PersonReadiness {
    let profile = &facts.profile;
    let methods = Methods::of(facts, settings);
    let coverage: Vec<Coverage> = profile
        .coverage
        .iter()
        .map(|cell| Coverage::of(cell, facts, &methods))
        .collect();
    let is_member = facts.standing == Standing::Member;
    let is_undelivered = |method: &ReadinessMethodRecord| {
        facts.undelivered.contains_key(&method.method_id)
            && methods
                .usable
                .iter()
                .any(|usable| usable.method_id == method.method_id)
    };
    let status = if !is_member || methods.reaching.is_empty() {
        Status::NotReachable
    } else if !methods.undelivered.is_empty() || coverage.iter().any(Coverage::is_gap) {
        Status::PartiallyReady
    } else {
        Status::Ready
    };

    let mut reasons = match (facts.standing, status) {
        (Standing::Invited, _) => NOT_JOINED.map(str::to_string).to_vec(),
        (Standing::NotAMember, _) => NOT_A_MEMBER.map(str::to_string).to_vec(),
        (Standing::Member, Status::NotReachable) if methods.verified.is_empty() => {
            methods.why_none_is_verified()
        }
        (Standing::Member, Status::NotReachable) => methods.why_none_is_usable(settings),
        (Standing::Member, _) => {
            let mut reasons = methods.undelivered.clone();
            reasons.extend(uncovered(facts, &coverage, &methods, settings));
            reasons
        }
    };
    let is_missing_phone_method = is_member
        && settings.require_phone_method_for_on_call
        && !methods
            .verified
            .iter()
            .any(|method| PHONE_CHANNELS.contains(&method.method_type.as_str()));
    if is_missing_phone_method && status != Status::NotReachable {
        reasons.push(PHONE_REQUIRED.to_string());
    }

    let first_filled = |names: [&str; 2]| {
        names
            .into_iter()
            .map(str::trim)
            .find(|name| !name.is_empty())
            .unwrap_or("Unknown User")
            .to_string()
    };
    PersonReadiness {
        user_id: profile.user_id.clone(),
        user_name: first_filled([&profile.user_name, &profile.user_email]),
        user_email: profile.user_email.clone(),
        user_profile_picture_id: profile.user_profile_picture_id.clone(),
        status,
        methods: profile
            .methods
            .iter()
            .map(|method| ReadinessMethodRecord {
                is_undelivered: is_undelivered(method),
                ..method.clone()
            })
            .collect(),
        coverage,
        reasons,
        is_missing_phone_method,
        reached_via,
        teams,
    }
}

/// The readiness of everybody the policy `policy_id` can page, or - with none - every policy of
/// the project: somebody on two is in it once.
pub async fn summary(
    store: &dyn OnCallStore,
    project_id: &str,
    policy_id: Option<&str>,
    now: DateTime<Utc>,
) -> Result<ReadinessSummary, DomainError> {
    let policies = match policy_id {
        Some(policy_id) => vec![policy_id.to_string()],
        None => policy_ids(store, project_id).await?,
    };
    summary_for_policies(store, project_id, &policies, policy_id, now).await
}

/// The readiness of everybody the caller-scoped `policies` can page.
pub async fn summary_for_policies(
    store: &dyn OnCallStore,
    project_id: &str,
    policies: &[String],
    policy_id: Option<&str>,
    now: DateTime<Utc>,
) -> Result<ReadinessSummary, DomainError> {
    let settings = store.get_project_readiness_settings(project_id).await?;
    let mut people = people_paged_by(store, project_id, policies, &settings, now).await?;
    people.sort_by_cached_key(|person| {
        (
            person.status,
            person.user_name.to_lowercase(),
            person.user_id.clone(),
        )
    });
    Ok(ReadinessSummary {
        project_id: project_id.to_string(),
        on_call_duty_policy_id: policy_id.map(str::to_string),
        is_fallback_enabled: settings.is_fallback_enabled,
        people,
    })
}

/// The readiness of everybody `policies` can page.
async fn people_paged_by(
    store: &dyn OnCallStore,
    project_id: &str,
    policies: &[String],
    settings: &ProjectReadinessSettings,
    now: DateTime<Utc>,
) -> Result<Vec<PersonReadiness>, DomainError> {
    let reached = whom_they_reach(store, project_id, policies, now).await?;
    let people: Vec<String> = reached.keys().cloned().collect();
    let people = store.readiness_facts(project_id, &people).await?;
    Ok(people
        .iter()
        .map(|facts| {
            let (reached_via, teams) = reached
                .get(&facts.profile.user_id.to_lowercase())
                .map(Reached::as_said)
                .unwrap_or_default();
            assess(facts, settings, reached_via, teams)
        })
        .collect())
}

/// Whether a page of one of `policies` reaches somebody.
pub async fn reaches_somebody(
    store: &dyn OnCallStore,
    project_id: &str,
    policies: &[String],
    now: DateTime<Utc>,
) -> Result<bool, DomainError> {
    if policies.is_empty() {
        return Ok(false);
    }
    let settings = store.get_project_readiness_settings(project_id).await?;
    let people = people_paged_by(store, project_id, policies, &settings, now).await?;
    Ok(people
        .iter()
        .any(|person| person.status != Status::NotReachable))
}

/// How pages reach the member `user_id` of the project, on a policy or not. `None` for anybody
/// who is no member: no page goes to them, whatever they set up.
pub async fn reach_of(
    store: &dyn OnCallStore,
    project_id: &str,
    user_id: &str,
) -> Result<Option<Reach>, DomainError> {
    let people = store
        .readiness_facts(project_id, &[user_id.to_string()])
        .await?;
    let Some(facts) = people
        .iter()
        .find(|facts| facts.standing == Standing::Member)
    else {
        return Ok(None);
    };
    let settings = store.get_project_readiness_settings(project_id).await?;
    let methods = Methods::of(facts, &settings);
    let channels = |methods: &[&ReadinessMethodRecord]| -> Vec<String> {
        let names = methods.iter().map(|method| method.method_type.as_str());
        distinct(names).into_iter().map(str::to_string).collect()
    };
    Ok(Some(Reach {
        verified: channels(&methods.verified),
        arriving: channels(&methods.reaching),
    }))
}

/// The readiness of the member `user_id` of the project, on a policy or not: what is asked
/// before somebody is put on one. `None` for anybody who is no member.
pub async fn of_member(
    store: &dyn OnCallStore,
    project_id: &str,
    user_id: &str,
    now: DateTime<Utc>,
) -> Result<Option<PersonReadiness>, DomainError> {
    let people = of_people(store, project_id, &[user_id.to_string()], now).await?;
    Ok(people
        .into_iter()
        .find(|(facts, _)| facts.standing == Standing::Member)
        .map(|(_, person)| person))
}

/// The readiness of the member `user_id` of the project scoped to `policies`, so `reached_via`
/// and `teams` reflect only policies the caller is permitted to read.
pub async fn of_member_for_policies(
    store: &dyn OnCallStore,
    project_id: &str,
    user_id: &str,
    policies: &[String],
    now: DateTime<Utc>,
) -> Result<Option<PersonReadiness>, DomainError> {
    let people = store
        .readiness_facts(project_id, &[user_id.to_string()])
        .await?;
    let Some(facts) = people
        .into_iter()
        .find(|facts| facts.standing == Standing::Member)
    else {
        return Ok(None);
    };
    let reached = whom_they_reach(store, project_id, policies, now).await?;
    let settings = store.get_project_readiness_settings(project_id).await?;
    let (reached_via, teams) = reached
        .get(&facts.profile.user_id.to_lowercase())
        .map(Reached::as_said)
        .unwrap_or_default();
    Ok(Some(assess(&facts, &settings, reached_via, teams)))
}

/// The people `policies` can page, by their ids in lower case.
pub(crate) async fn user_ids_paged_by(
    store: &dyn OnCallStore,
    project_id: &str,
    policies: &[String],
    now: DateTime<Utc>,
) -> Result<HashSet<String>, DomainError> {
    let reached = whom_they_reach(store, project_id, policies, now).await?;
    Ok(reached.into_keys().collect())
}

/// The readiness of the people `user_ids`, on a policy or not, members or not, each beside what
/// it was worked out from. Somebody without an account is left out.
pub(crate) async fn of_people(
    store: &dyn OnCallStore,
    project_id: &str,
    user_ids: &[String],
    now: DateTime<Utc>,
) -> Result<Vec<(ReadinessFacts, PersonReadiness)>, DomainError> {
    let people = store.readiness_facts(project_id, user_ids).await?;
    if people.is_empty() {
        return Ok(Vec::new());
    }
    let policies = policy_ids(store, project_id).await?;
    let reached = whom_they_reach(store, project_id, &policies, now).await?;
    let settings = store.get_project_readiness_settings(project_id).await?;
    Ok(people
        .into_iter()
        .map(|facts| {
            let (reached_via, teams) = reached
                .get(&facts.profile.user_id.to_lowercase())
                .map(Reached::as_said)
                .unwrap_or_default();
            let person = assess(&facts, &settings, reached_via, teams);
            (facts, person)
        })
        .collect())
}

/// The project's policies, but for the archived ones, which page nobody.
async fn policy_ids(store: &dyn OnCallStore, project_id: &str) -> Result<Vec<String>, DomainError> {
    let policies = store.list_policies_in_service(project_id).await?;
    Ok(policies.into_iter().map(|policy| policy.id).collect())
}

/// How policies reach one person.
#[derive(Debug, Default)]
struct Reached {
    via: BTreeSet<ReachedVia>,
    /// The teams, by id.
    teams: BTreeMap<String, ReadinessTeam>,
}

impl Reached {
    /// As it is said: the ways in their order, the teams by name.
    fn as_said(&self) -> (Vec<ReachedVia>, Vec<ReadinessTeam>) {
        let mut teams: Vec<ReadinessTeam> = self.teams.values().cloned().collect();
        teams.sort_by_cached_key(|team| (team.name.to_lowercase(), team.id.clone()));
        (self.via.iter().copied().collect(), teams)
    }
}

/// Everybody `policies` can page, by id (`resolveResponders`): those their escalation rules
/// name, the accepted members of the teams and everybody on a layer of the schedules they
/// name - next week's rotation misses a page as surely as this week's - and those an override
/// that has not ended sends pages to: a global one, one of these policies, or one on a schedule
/// they name. Somebody who left and is still named is among them.
async fn whom_they_reach(
    store: &dyn OnCallStore,
    project_id: &str,
    policies: &[String],
    now: DateTime<Utc>,
) -> Result<BTreeMap<String, Reached>, DomainError> {
    let mut reached: BTreeMap<String, Reached> = BTreeMap::new();
    let mut teams: HashMap<String, Option<TeamRecord>> = HashMap::new();
    let mut schedules: HashMap<String, Option<OnCallScheduleRecord>> = HashMap::new();
    for policy_id in policies {
        for rule in store.list_escalation_rules(policy_id).await? {
            for user_id in &rule.user_ids {
                reach(&mut reached, user_id, ReachedVia::Direct);
            }
            for team_id in rule.team_ids.iter().map(|id| id.to_lowercase()) {
                if !teams.contains_key(&team_id) {
                    teams.insert(team_id.clone(), store.get_team(&team_id).await?);
                }
                let Some(Some(team)) = teams.get(&team_id) else {
                    continue;
                };
                for user_id in &team.member_user_ids {
                    let person = reach(&mut reached, user_id, ReachedVia::Team);
                    let team = ReadinessTeam {
                        id: team.id.clone(),
                        name: team.name.clone(),
                        created_at: Some(team.created_at),
                    };
                    person.teams.insert(team_id.clone(), team);
                }
            }
            let named = rule
                .schedule_ids
                .iter()
                .chain(&rule.next_in_rotation_schedule_ids);
            for schedule_id in named.map(|id| id.to_lowercase()) {
                if !schedules.contains_key(&schedule_id) {
                    let schedule = store.get_schedule(&schedule_id).await?;
                    schedules.insert(schedule_id.clone(), schedule);
                }
                let Some(Some(schedule)) = schedules.get(&schedule_id) else {
                    continue;
                };
                for user in schedule.layers.iter().flat_map(|layer| &layer.layer_users) {
                    reach(&mut reached, &user.user_id, ReachedVia::Schedule);
                }
            }
        }
    }
    let policies: HashSet<String> = policies.iter().map(|id| id.to_lowercase()).collect();
    for over in store.list_overrides(project_id).await? {
        let over = over.record;
        let is_paged = |schedule: &str| {
            let read = schedules.get(&schedule.to_lowercase());
            read.is_some_and(Option::is_some)
        };
        let is_theirs = over
            .policy_id()
            .is_none_or(|policy| policies.contains(&policy.to_lowercase()))
            && over.schedule_id().is_none_or(is_paged);
        if let (true, true, Some(user_id)) =
            (over.ends_at > now, is_theirs, &over.route_alerts_to_user_id)
        {
            reach(&mut reached, user_id, ReachedVia::Override);
        }
    }
    Ok(reached)
}

/// Adds that `user_id` is reached `via` to `reached`, and answers how they are.
fn reach<'a>(
    reached: &'a mut BTreeMap<String, Reached>,
    user_id: &str,
    via: ReachedVia,
) -> &'a mut Reached {
    let person = reached.entry(user_id.to_lowercase()).or_default();
    person.via.insert(via);
    person
}
