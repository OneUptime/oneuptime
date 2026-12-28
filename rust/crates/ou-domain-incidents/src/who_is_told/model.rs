//! Who is told when a monitor goes down, and where the chain breaks (`Types/Monitor/WhoIsTold.ts`,
//! #6810): the shape of a monitor's chain - each criteria, what it opens, the policies that page,
//! whom their levels reach and by what - and the breaks worked out of it, each a place the chain
//! stops short of a person, in a sentence that says what to change.
//!
//! Pure: the resolver ([`super::paging`]) reads a chain as Setup Health needs it
//! (`WhoIsToldService.resolveProject`, breaks only), and the breaks are worked out here, where a
//! test can hand them any chain. Only what a break or a Setup Health finding reads is kept: who
//! is emailed by name, the status pages, workspace rules and workflows are the card's, which a
//! resolve for breaks only leaves out too.
//!
//! A policy the reader may not read (`WhoIsToldPolicy.isHidden`) is not kept either: a resolve
//! for breaks only reads every policy as OneUptime, and hides none.

use super::targets::{NotPaged, ReachedThrough};
use std::collections::HashSet;

macro_rules! text_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name {
            $($(#[$vmeta])* $variant),+
        }

        impl $name {
            /// Every value, in the order Node's enum declares them.
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            /// The value as Node's enum writes it.
            pub fn as_str(self) -> &'static str {
                match self {
                    $($name::$variant => $text),+
                }
            }

            /// The value Node's enum writes as `text`.
            pub fn parse(text: &str) -> Option<Self> {
                match text {
                    $($text => Some($name::$variant),)+
                    _ => None,
                }
            }
        }
    };
}

text_enum! {
    /// A channel a page goes out by (`OnCallPageChannel`).
    Channel {
        /// A phone call.
        Call => "Call",
        /// A text message.
        Sms => "SMS",
        /// WhatsApp.
        WhatsApp => "WhatsApp",
        /// Telegram.
        Telegram => "Telegram",
        /// A push notification.
        Push => "Push",
        /// An email.
        Email => "Email",
        /// Slack.
        Slack => "Slack",
        /// Microsoft Teams.
        MicrosoftTeams => "Microsoft Teams",
        /// Mattermost.
        Mattermost => "Mattermost",
        /// A webhook.
        Webhook => "Webhook",
        /// A custom channel.
        CustomChannel => "Custom Channel",
    }
}

impl Channel {
    /// What a sentence calls it (`getOnCallPageChannelName`): "phone call", "SMS".
    pub fn name(self) -> &'static str {
        match self {
            Self::Call => "phone call",
            Self::Sms => "SMS",
            Self::WhatsApp => "WhatsApp",
            Self::Telegram => "Telegram",
            Self::Push => "push notification",
            Self::Email => "email",
            Self::Slack => "Slack",
            Self::MicrosoftTeams => "Microsoft Teams",
            Self::Mattermost => "Mattermost",
            Self::Webhook => "webhook",
            Self::CustomChannel => "custom channel",
        }
    }
}

text_enum! {
    /// What a criteria opens (`OnCallTestPageRecordKind`).
    RecordKind {
        /// An incident.
        Incident => "Incident",
        /// An alert.
        Alert => "Alert",
    }
}

text_enum! {
    /// Why a target of an escalation level reaches nobody (`OnCallTestPageNotPagedCode`).
    NotPagedCode {
        /// The policy has no escalation levels.
        PolicyHasNoLevels => "PolicyHasNoLevels",
        /// The level names no team, person or schedule.
        LevelNamesNobody => "LevelNamesNobody",
        /// A team it names has no members.
        TeamHasNoMembers => "TeamHasNoMembers",
        /// A schedule it pages by rotation has nobody next.
        NobodyNextInRotation => "NobodyNextInRotation",
        /// A schedule it names has nobody on call now.
        NobodyOnCall => "NobodyOnCall",
        /// A schedule it names is in its off hours: nobody is meant to be on call now.
        OffHours => "OffHours",
        /// Somebody it names is away, and nobody covers for them.
        AwayWithNobodyCovering => "AwayWithNobodyCovering",
        /// Somebody it names is not a member of the project.
        NotProjectMember => "NotProjectMember",
    }
}

text_enum! {
    /// Why a person a policy reaches cannot be told by a page of this severity
    /// (`WhoIsToldPersonProblem`).
    PersonProblem {
        /// They opted out of pages of this severity.
        OptedOut => "OptedOut",
        /// No rule of theirs covers the severity, and the project does not fall back.
        NoRuleNoFallback => "NoRuleNoFallback",
        /// No method a page would use is verified.
        NoVerifiedMethod => "NoVerifiedMethod",
        /// Every method a page would use is switched off in the project.
        ChannelsOff => "ChannelsOff",
        /// Every method a page would use is one whose last pages were not delivered.
        PagesNotDelivered => "PagesNotDelivered",
    }
}

impl PersonProblem {
    /// Why they can't be paged, after their name (`WHO_IS_TOLD_PERSON_PROBLEM_CLAUSES`).
    pub fn clause(self) -> &'static str {
        match self {
            Self::OptedOut => "opted out of pages of this severity",
            Self::NoRuleNoFallback => "has no on-call rule for this severity, and this project doesn't fall back to verified methods",
            Self::NoVerifiedMethod => "has no verified notification method",
            Self::ChannelsOff => "is reached only by channels that are switched off",
            Self::PagesNotDelivered => "is paged only where their last pages were not delivered",
        }
    }
}

/// One person an escalation level reaches right now (`WhoIsToldPerson`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Person {
    /// Their id.
    pub user_id: String,
    /// Their name.
    pub name: String,
    /// What brings the page to them; `None` for one the level names themselves.
    pub reached_through: Option<ReachedThrough>,
    /// The channels a page of this severity reaches them by, in order.
    pub channels: Vec<Channel>,
    /// Of those, the ones the page's first notifications go out by as it starts (#8860): none
    /// when the first of them waits.
    pub channels_at_once: Vec<Channel>,
    /// No rule of theirs can page them for the severity: a page goes to what the fallback picks.
    pub is_fallback: bool,
    /// Whether a page reaches them.
    pub is_reachable: bool,
    /// Why it does not.
    pub problem: Option<PersonProblem>,
    /// The channels their rules for the severity go through, when each of them is off.
    pub channels_off: Vec<Channel>,
}

/// What a page of one severity does for one person (`getWhoIsToldPersonReach`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PersonReach {
    /// The channels it reaches them by, or the ones that would.
    pub channels: Vec<Channel>,
    /// The channels its first notifications go out by as it starts (`getChannelsAtOnce`).
    pub channels_at_once: Vec<Channel>,
    /// Whether it goes to what the fallback picks of their methods.
    pub is_fallback: bool,
    /// The channels their rules go through, when each of them is off.
    pub channels_off: Vec<Channel>,
    /// Whether it reaches them.
    pub is_reachable: bool,
    /// Why it does not.
    pub problem: Option<PersonProblem>,
}

/// A method one of a person's rules for a severity pages: its channel, whether it is verified,
/// whether its last pages were not delivered, and whether the rule waits before it pages it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuleMethod {
    /// Its channel.
    pub channel: Channel,
    /// Whether a page may go to it.
    pub is_verified: bool,
    /// Whether its last pages were not delivered.
    pub is_undelivered: bool,
    /// Whether its rule pages it only some minutes after the page starts.
    pub waits: bool,
}

/// What a person's reach is worked out from (`getWhoIsToldPersonReach`'s arguments).
#[derive(Debug, Clone, Default)]
pub struct PersonReachInputs<'a> {
    /// The methods their rules for the severity use.
    pub rule_methods: &'a [RuleMethod],
    /// No rule of theirs covers the severity.
    pub has_no_rule: bool,
    /// They opted out of the severity.
    pub is_opted_out: bool,
    /// What the fallback picks of their methods, in the order it sends them: read when none of
    /// their rules can page them ([`rules_page`]).
    pub fallback_channels: &'a [Channel],
    /// The channels by which the fallback picks only methods whose last pages were not
    /// delivered.
    pub undelivered_fallback_channels: &'a [Channel],
    /// Every channel of theirs with a verified method, whatever rule uses it.
    pub verified_channels: &'a [Channel],
    /// Whether the project falls back to verified methods.
    pub is_fallback_enabled: bool,
    /// The channels that are off: the project's, and push while the server has it off.
    pub channels_off: &'a [Channel],
}

/// The channels by which the rules that name `methods` page somebody while `channels_off` send
/// nothing.
pub fn rules_page(methods: &[RuleMethod], channels_off: &[Channel]) -> Vec<Channel> {
    let verified = methods.iter().filter(|method| method.is_verified);
    let is_on = |channel: &Channel| !channels_off.contains(channel);
    each_once(verified.map(|method| method.channel).filter(is_on))
}

/// Each channel once, in the order first met (`eachOnce`).
fn each_once(channels: impl IntoIterator<Item = Channel>) -> Vec<Channel> {
    let mut once = Vec::new();
    for channel in channels {
        if !once.contains(&channel) {
            once.push(channel);
        }
    }
    once
}

/// How a page of one severity reaches one person, as the real page does
/// (`getWhoIsToldPersonReach`): by their rules for the kind and severity; when none of them can
/// send it, unless the project turned the fallback off or they opted out, by what the fallback
/// picks of their methods. A channel that is off sends nothing, and a method whose last pages
/// were not delivered reaches nobody.
pub fn person_reach(inputs: &PersonReachInputs<'_>) -> PersonReach {
    let by_rules = rules_page(inputs.rule_methods, inputs.channels_off);
    let falls_back = by_rules.is_empty();
    let rules_off = if falls_back {
        rules_page(inputs.rule_methods, &[])
    } else {
        Vec::new()
    };
    let unreachable =
        |channels: Vec<Channel>, is_fallback: bool, problem: PersonProblem| PersonReach {
            channels_off: rules_off.clone(),
            channels,
            channels_at_once: Vec::new(),
            is_fallback,
            is_reachable: false,
            problem: Some(problem),
        };
    // A rule of theirs counts for more than an opt-out beside it, also on a channel that is off.
    if inputs.is_opted_out && falls_back && rules_off.is_empty() {
        return unreachable(Vec::new(), false, PersonProblem::OptedOut);
    }
    if inputs.has_no_rule && !inputs.is_fallback_enabled {
        return unreachable(Vec::new(), false, PersonProblem::NoRuleNoFallback);
    }
    let verified = if !falls_back {
        by_rules
    } else if inputs.is_fallback_enabled {
        each_once(inputs.fallback_channels.iter().copied())
    } else {
        Vec::new()
    };
    if verified.is_empty() {
        // Nothing sends it while a method of theirs is verified on a channel that is off: that
        // switch is the break.
        let theirs =
            inputs.verified_channels.iter().copied().filter(|channel| {
                inputs.is_fallback_enabled && inputs.channels_off.contains(channel)
            });
        let switched_off = each_once(rules_off.iter().copied().chain(theirs));
        if !switched_off.is_empty() {
            return unreachable(switched_off, inputs.has_no_rule, PersonProblem::ChannelsOff);
        }
        return unreachable(
            Vec::new(),
            inputs.has_no_rule,
            PersonProblem::NoVerifiedMethod,
        );
    }
    let channels: Vec<Channel> = verified
        .iter()
        .copied()
        .filter(|channel| !inputs.channels_off.contains(channel))
        .collect();
    if channels.is_empty() {
        return unreachable(verified, falls_back, PersonProblem::ChannelsOff);
    }
    // The channels a page still gets through by: one with a method whose last pages were
    // delivered.
    let delivered: Vec<Channel> = channels
        .iter()
        .copied()
        .filter(|channel| {
            if falls_back {
                return !inputs.undelivered_fallback_channels.contains(channel);
            }
            inputs.rule_methods.iter().any(|method| {
                method.channel == *channel && method.is_verified && !method.is_undelivered
            })
        })
        .collect();
    if delivered.is_empty() {
        return unreachable(channels, falls_back, PersonProblem::PagesNotDelivered);
    }
    // The fallback sends at once to all it picks; a rule may wait first.
    let channels_at_once = if falls_back {
        delivered.clone()
    } else {
        each_once(
            inputs
                .rule_methods
                .iter()
                .filter(|method| method.is_verified && !method.is_undelivered && !method.waits)
                .map(|method| method.channel)
                .filter(|channel| delivered.contains(channel)),
        )
    };
    PersonReach {
        channels: delivered,
        channels_at_once,
        is_fallback: falls_back,
        channels_off: rules_off,
        is_reachable: true,
        problem: None,
    }
}

/// An escalation level after the first (`WhoIsToldEscalationLevel`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EscalationLevel {
    /// Its order: 2 and up.
    pub order: i64,
    /// How many minutes the level before it waits for an answer.
    pub escalate_after_in_minutes: Option<i64>,
    /// Who it reaches right now.
    pub people: Vec<Person>,
    /// Why each of its targets that reaches nobody does.
    pub not_paged: Vec<NotPaged>,
}

/// Whether and how many times a policy starts over after its last level
/// (`WhoIsToldRepeatPolicy`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RepeatPolicy {
    /// Repeat is on.
    pub is_enabled: bool,
    /// How many times.
    pub repeat_times: i64,
    /// On, with no repeats: it never repeats.
    pub is_broken: bool,
}

/// One on-call policy what opens runs (`WhoIsToldPolicy`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Policy {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// The criteria names it for what it opens.
    pub is_named_by_criteria: bool,
    /// The on-call rules that run it.
    pub rule_ids: Vec<String>,
    /// Whether its run pages its first level as what opens is created (#8860), rather than when
    /// an on-call rule that holds it lets it: in its working hours, or after OneUptime AI.
    pub pages_at_once: bool,
    /// How many escalation levels it has.
    pub level_count: usize,
    /// Who its first level reaches right now.
    pub people: Vec<Person>,
    /// Why each target of its first level that reaches nobody does.
    pub not_paged: Vec<NotPaged>,
    /// Its levels after the first, in order.
    pub later_levels: Vec<EscalationLevel>,
    /// How it repeats after its last level.
    pub repeat_policy: Option<RepeatPolicy>,
}

impl Policy {
    /// Every person its levels reach (`getAllPolicyPeople`).
    fn all_people(&self) -> impl Iterator<Item = &Person> {
        self.people.iter().chain(
            self.later_levels
                .iter()
                .flat_map(|level| level.people.iter()),
        )
    }
}

text_enum! {
    /// Whom an owner is (`WhoIsToldOwnerKind`).
    OwnerKind {
        /// A person.
        User => "User",
        /// A team.
        Team => "Team",
    }
}

text_enum! {
    /// Why the Created email never reaches an owner (`WhoIsToldOwnerProblem`).
    OwnerProblem {
        /// A person who left the project, or never accepted its invitation.
        NotInProject => "NotInProject",
        /// A team of the project with nobody in it who is a member of the project.
        TeamHasNobodyInProject => "TeamHasNobodyInProject",
        /// A team of another project.
        TeamOfAnotherProject => "TeamOfAnotherProject",
    }
}

text_enum! {
    /// Why the owners' email of something new goes to whom it does (`WhoIsToldOwnersSource`).
    OwnersSource {
        /// The criteria names owners, or the network device its monitor watches has some; owner
        /// rules may add more.
        Named => "Named",
        /// Nobody is named: only owner rules add owners.
        OwnerRules => "OwnerRules",
        /// Nobody is named or added: the project's owners are emailed instead.
        ProjectOwners => "ProjectOwners",
        /// A status change alone: the monitor's own owners are emailed.
        MonitorOwners => "MonitorOwners",
    }
}

text_enum! {
    /// What named an owner (`WhoIsToldOwnerAddedBy`).
    OwnerAddedBy {
        /// The monitor's criteria.
        Criteria => "Criteria",
        /// The network device the monitor watches.
        NetworkDevice => "NetworkDevice",
        /// An owner rule.
        OwnerRule => "OwnerRule",
        /// The Episode Owners of the grouping rule that opens the episode.
        GroupingRule => "GroupingRule",
        /// An owner rule for episodes.
        EpisodeOwnerRule => "EpisodeOwnerRule",
    }
}

/// A rule, by id and name (`WhoIsToldRule`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rule {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
}

/// An owner the Created email never reaches (`WhoIsToldOwnerNotReached`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerNotReached {
    /// A person or a team.
    pub kind: OwnerKind,
    /// Their id.
    pub id: String,
    /// A team of the project's name; empty for a person, and another project's team.
    pub name: String,
    /// Why.
    pub problem: OwnerProblem,
    /// What named them.
    pub added_by: OwnerAddedBy,
    /// The rule that names them: an owner rule, or the grouping rule that opens the episode.
    pub rule: Option<Rule>,
    /// The network device whose owner they are.
    pub network_device_id: Option<String>,
}

/// Who will own a record, by id (`WhoIsToldOwnerIds`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnerIds {
    /// The people.
    pub user_ids: Vec<String>,
    /// The project's teams.
    pub team_ids: Vec<String>,
}

/// Who may read an incident, an alert or an episode once it is open, by what it says itself:
/// whoever may read its kind or, when it opens private, its owners alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Readership<'a> {
    /// Whether it opens private.
    pub is_private: bool,
    /// Who will own it.
    pub owner_ids: &'a OwnerIds,
}

/// The episode a grouping rule opens for what opens, and the policies it pages
/// (`WhoIsToldEpisode`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Episode {
    /// The policies it pages, each once.
    pub policies: Vec<Policy>,
    /// Its owners that its Created email never reaches.
    pub owners_not_reached: Vec<OwnerNotReached>,
    /// Whether a privacy rule makes it private. What opens it may be private and it is not.
    pub is_private: bool,
    /// Who will own it, by id: who may read it once it is private.
    pub owner_ids: OwnerIds,
    /// Hidden from the reader: private, and not theirs to see.
    pub is_hidden: bool,
}

impl Episode {
    /// Who may read it.
    pub fn readership(&self) -> Readership<'_> {
        Readership {
            is_private: self.is_private,
            owner_ids: &self.owner_ids,
        }
    }
}

/// The grouping rule that groups what opens into an episode (`WhoIsToldGroupingRule`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroupingRule {
    /// Its id.
    pub id: String,
    /// How many ongoing records it waits for before it opens an episode; one or less is no wait.
    pub records_to_open: i64,
    /// Whether it notifies on its episodes instead of each alert in them ("Notify on episode
    /// instead of each alert"): an alert in one runs none of its own policies, emails none of its
    /// owners and posts nothing in chat.
    pub notifies_on_episode_only: bool,
    /// The episode it opens.
    pub episode: Option<Episode>,
}

/// The incident an alert incident rule declares from an alert (`WhoIsToldDeclaration`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declaration {
    /// The rule.
    pub rule: Rule,
    /// The incident.
    pub incident: Box<Event>,
}

/// One incident or alert a criteria opens (`WhoIsToldEvent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// An incident or an alert.
    pub kind: RecordKind,
    /// The policies it runs.
    pub policies: Vec<Policy>,
    /// Owners the Created email never reaches.
    pub owners_not_reached: Vec<OwnerNotReached>,
    /// Whether it opens private.
    pub is_private: bool,
    /// Who will own it, by id: who may read it once it is private.
    pub owner_ids: OwnerIds,
    /// The incident an alert incident rule declares from it.
    pub declares: Option<Declaration>,
    /// The grouping rule that groups it into an episode.
    pub grouping_rule: Option<GroupingRule>,
    /// Hidden from the reader: private, and not theirs to see.
    pub is_hidden: bool,
}

impl Event {
    /// A new event of `kind`, paging nobody.
    pub fn new(kind: RecordKind) -> Self {
        Self {
            kind,
            policies: Vec::new(),
            owners_not_reached: Vec::new(),
            is_private: false,
            owner_ids: OwnerIds::default(),
            declares: None,
            grouping_rule: None,
            is_hidden: false,
        }
    }

    /// Who may read it.
    pub fn readership(&self) -> Readership<'_> {
        Readership {
            is_private: self.is_private,
            owner_ids: &self.owner_ids,
        }
    }

    /// Who may read it, and who may read the episode a grouping rule opens for it.
    pub(crate) fn readerships(&self) -> impl Iterator<Item = Readership<'_>> {
        std::iter::once(self.readership()).chain(self.episode().map(Episode::readership))
    }

    /// Marks what is hidden from a reader of what it opens: itself, its episode, and the same of
    /// the incident an alert incident rule declares from it.
    pub(crate) fn mark_hidden(&mut self, is_hidden: &dyn Fn(Readership<'_>) -> bool) {
        self.is_hidden = is_hidden(self.readership());
        let episode = self.grouping_rule.as_mut();
        if let Some(episode) = episode.and_then(|rule| rule.episode.as_mut()) {
            episode.is_hidden = is_hidden(episode.readership());
        }
        if let Some(declares) = self.declares.as_mut() {
            declares.incident.mark_hidden(is_hidden);
        }
    }

    /// The episode a grouping rule opens for it.
    pub(crate) fn episode(&self) -> Option<&Episode> {
        self.grouping_rule.as_ref()?.episode.as_ref()
    }

    /// Whether the episode a grouping rule opens for it is hidden from a reader.
    fn hides_episode(&self, is_hidden: &dyn Fn(Readership<'_>) -> bool) -> bool {
        self.episode()
            .is_some_and(|episode| is_hidden(episode.readership()))
    }

    /// Whether a record that is hidden from a reader may page somebody for it: its episode, the
    /// incident an alert incident rule declares from it, or that one's episode.
    fn may_page_unseen(&self, is_hidden: &dyn Fn(Readership<'_>) -> bool) -> bool {
        self.hides_episode(is_hidden)
            || self.declares.as_ref().is_some_and(|declares| {
                let incident = &declares.incident;
                is_hidden(incident.readership()) || incident.hides_episode(is_hidden)
            })
    }

    /// The policies it runs that a reader may be told of: its own, then its episode's unless that
    /// is hidden from them.
    fn policies_told(&self, is_hidden: &dyn Fn(Readership<'_>) -> bool) -> Vec<&Policy> {
        if self.hides_episode(is_hidden) {
            self.policies.iter().collect()
        } else {
            self.paged_policies().collect()
        }
    }

    /// The policies the episode a grouping rule opens for it pages
    /// (`getWhoIsToldEpisodePolicies`).
    pub fn episode_policies(&self) -> &[Policy] {
        self.episode()
            .map(|episode| episode.policies.as_slice())
            .unwrap_or_default()
    }

    /// The owners that no Created email reaches: its own, then those of the episode a grouping
    /// rule opens for it (`getWhoIsToldOwnersNotReached`), unless that is hidden from the reader.
    pub fn all_owners_not_reached(&self) -> impl Iterator<Item = &OwnerNotReached> {
        let of_episode = self.episode().filter(|episode| !episode.is_hidden);
        self.owners_not_reached.iter().chain(
            of_episode
                .into_iter()
                .flat_map(|episode| &episode.owners_not_reached),
        )
    }

    /// Every policy it runs: its own, then its episode's (`getWhoIsToldPagedPolicies`).
    pub fn paged_policies(&self) -> impl Iterator<Item = &Policy> {
        self.policies.iter().chain(self.episode_policies().iter())
    }

    /// Whether it leaves everybody it would tell to its episode (`isWhoIsToldLeftToEpisode`): its
    /// grouping rule notifies on the episode instead, and opens one with the first alert. A rule
    /// that waits for more alerts lets each of them notify for itself until they are enough.
    pub(crate) fn is_left_to_episode(&self) -> bool {
        self.grouping_rule
            .as_ref()
            .is_some_and(|rule| rule.notifies_on_episode_only && rule.records_to_open <= 1)
    }

    /// Whether nobody is paged for it once it is in an episode
    /// (`isWhoIsToldSilentInItsEpisode`): its grouping rule notifies on the episode instead, and
    /// no policy runs for the episode.
    fn is_silent_in_its_episode(&self) -> bool {
        self.episode_policies().is_empty()
            && self
                .grouping_rule
                .as_ref()
                .is_some_and(|rule| rule.notifies_on_episode_only)
    }
}

/// One criteria of the monitor, in the order they are checked (`WhoIsToldCriteria`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Criteria {
    /// The status it sets, when it changes the monitor's status.
    pub status_name: Option<String>,
    /// What it opens.
    pub events: Vec<Event>,
}

/// The channels everything goes out by (`WhoIsToldChannels`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Channels {
    /// OneUptime Cloud: SMS and calls are paid from the project's balance.
    pub is_billing_enabled: bool,
    /// The project's switches.
    pub is_sms_on: bool,
    pub is_call_on: bool,
    pub is_whatsapp_on: bool,
    pub is_telegram_on: bool,
    /// The project sends its SMS, and its calls, through an account of its own, with any provider.
    pub has_own_twilio_for_sms: bool,
    pub has_own_twilio_for_calls: bool,
    /// OneUptime Cloud: the balance, in US cents, and whether it recharges itself.
    pub balance_in_usd_cents: Option<i64>,
    pub is_auto_recharge_on: Option<bool>,
    /// The server has push notifications turned off.
    pub is_push_off: bool,
    /// Self-hosted: whether the server can send each kind; `None` where it is not known.
    pub server_can_send_email: Option<bool>,
    pub server_can_send_sms: Option<bool>,
    pub server_can_call: Option<bool>,
}

/// The channels the project has switched off (`getChannelsSwitchedOff`).
pub fn channels_switched_off(channels: &Channels) -> Vec<Channel> {
    [
        (Channel::Sms, channels.is_sms_on),
        (Channel::Call, channels.is_call_on),
        (Channel::WhatsApp, channels.is_whatsapp_on),
        (Channel::Telegram, channels.is_telegram_on),
    ]
    .into_iter()
    .filter(|(_, is_on)| !is_on)
    .map(|(channel, _)| channel)
    .collect()
}

/// Whether a notification by `channel` goes out now, as the breaks judge it
/// (`canWhoIsToldChannelSendNow`): not by a channel the project switched off, not by push while
/// the server has it off, not by email, SMS or a call a self-hosted server cannot send yet -
/// unless the project's own account sends its SMS and calls - and on OneUptime Cloud not by one
/// paid from a balance that is empty and does not recharge itself.
pub fn can_channel_send_now(channel: Channel, channels: &Channels) -> bool {
    if channels_switched_off(channels).contains(&channel) {
        return false;
    }
    let has_no_balance = channels.is_billing_enabled
        && channels.is_auto_recharge_on != Some(true)
        && channels.balance_in_usd_cents.unwrap_or(0) <= 0;
    match channel {
        Channel::Email => channels.server_can_send_email != Some(false),
        Channel::Sms => {
            channels.has_own_twilio_for_sms
                || (channels.server_can_send_sms != Some(false) && !has_no_balance)
        }
        Channel::Call => {
            channels.has_own_twilio_for_calls
                || (channels.server_can_call != Some(false) && !has_no_balance)
        }
        Channel::WhatsApp | Channel::Telegram => !has_no_balance,
        Channel::Push => !channels.is_push_off,
        _ => true,
    }
}

text_enum! {
    /// A place the chain stops short of a person (`WhoIsToldBreakKind`).
    BreakKind {
        /// No criteria opens an incident or an alert, or changes the status.
        NothingHappens => "NothingHappens",
        /// What a criteria opens runs no policy.
        NobodyPaged => "NobodyPaged",
        /// An alert runs no policy, while incidents have on-call rules.
        OnlyIncidentsHaveRules => "OnlyIncidentsHaveRules",
        /// A grouping rule notifies on the episode instead of each alert, and the episode runs no
        /// policy.
        EpisodePagesNobody => "EpisodePagesNobody",
        /// A policy has no escalation levels.
        PolicyHasNoLevels => "PolicyHasNoLevels",
        /// A policy's first level reaches nobody right now.
        PolicyReachesNobody => "PolicyReachesNobody",
        /// A policy's later level reaches nobody right now.
        PolicyLaterLevelReachesNobody => "PolicyLaterLevelReachesNobody",
        /// A policy repeats 0 times.
        PolicyBrokenRepeatLoop => "PolicyBrokenRepeatLoop",
        /// A person a policy reaches can't be told.
        PersonUnreachable => "PersonUnreachable",
        /// A channel pages use is switched off in the project.
        ChannelOff => "ChannelOff",
        /// OneUptime Cloud: nothing left to pay for SMS and calls.
        NoBalance => "NoBalance",
        /// Self-hosted: the server can't send email, SMS or calls yet, or has push turned off.
        ServerCannotSend => "ServerCannotSend",
    }
}

text_enum! {
    /// The page that puts a break right (`WhoIsToldFix`).
    BreakFix {
        MonitorCriteria => "MonitorCriteria",
        IncidentOnCallRules => "IncidentOnCallRules",
        AlertOnCallRules => "AlertOnCallRules",
        AlertGroupingRules => "AlertGroupingRules",
        OnCallGuidedSetup => "OnCallGuidedSetup",
        OnCallPolicy => "OnCallPolicy",
        OnCallReadiness => "OnCallReadiness",
        ProjectNotificationSettings => "ProjectNotificationSettings",
        ProjectBilling => "ProjectBilling",
        ServerSettings => "ServerSettings",
    }
}

text_enum! {
    /// What a server-side break is about (`WhoIsToldServerChannel`).
    ServerChannel {
        /// Email.
        Email => "Email",
        /// Text messages.
        Sms => "SMS",
        /// Phone calls.
        Call => "Call",
        /// Push notifications.
        Push => "Push",
    }
}

/// What a break is about by channel: a page's, or the server's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakChannel {
    /// A channel pages go out by.
    Page(Channel),
    /// What the server sends.
    Server(ServerChannel),
}

impl BreakChannel {
    fn as_str(self) -> &'static str {
        match self {
            Self::Page(channel) => channel.as_str(),
            Self::Server(channel) => channel.as_str(),
        }
    }
}

/// A place the chain stops short of a person (`WhoIsToldBreak`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Break {
    /// What kind.
    pub kind: BreakKind,
    /// The sentence: what is wrong and what to change.
    pub message: String,
    /// The page that puts it right.
    pub fix: BreakFix,
    /// What opens, when it is about an incident or an alert.
    pub record_kind: Option<RecordKind>,
    /// The policy it is about, and its name.
    pub policy_id: Option<String>,
    pub policy_name: Option<String>,
    /// The later level it is about.
    pub level_order: Option<i64>,
    /// The person it is about, their name and why.
    pub user_id: Option<String>,
    pub user_name: Option<String>,
    pub problem: Option<PersonProblem>,
    /// The channel it is about.
    pub channel: Option<BreakChannel>,
}

impl Break {
    fn new(kind: BreakKind, fix: BreakFix) -> Self {
        Self {
            kind,
            message: String::new(),
            fix,
            record_kind: None,
            policy_id: None,
            policy_name: None,
            level_order: None,
            user_id: None,
            user_name: None,
            problem: None,
            channel: None,
        }
    }

    fn of_policy(kind: BreakKind, policy: &Policy) -> Self {
        Self {
            policy_id: Some(policy.id.clone()),
            policy_name: Some(policy.name.clone()).filter(|name| !name.is_empty()),
            ..Self::new(kind, BreakFix::OnCallPolicy)
        }
    }

    /// What makes two breaks the same one, said once (`getBreakKey`).
    fn key(&self) -> String {
        [
            self.kind.as_str().to_string(),
            self.record_kind
                .map(RecordKind::as_str)
                .unwrap_or_default()
                .to_string(),
            self.policy_id.clone().unwrap_or_default(),
            self.user_id.clone().unwrap_or_default(),
            self.channel
                .map(BreakChannel::as_str)
                .unwrap_or_default()
                .to_string(),
            self.level_order
                .filter(|order| *order != 0)
                .map(|order| order.to_string())
                .unwrap_or_default(),
        ]
        .join("|")
    }
}

/// "incidents" or "alerts", in a sentence (`recordsWord`).
fn records_word(kind: Option<RecordKind>) -> &'static str {
    if kind == Some(RecordKind::Alert) {
        "alerts"
    } else {
        "incidents"
    }
}

/// A break's sentence, from what it is about (`getWhoIsToldBreakMessage`).
pub fn break_message(brk: &Break) -> String {
    let policy = brk
        .policy_name
        .as_deref()
        .filter(|name| !name.is_empty())
        .map_or_else(
            || "An on-call policy".to_string(),
            |name| format!("On-call policy {name}"),
        );
    match brk.kind {
        BreakKind::NothingHappens => "No criteria of this monitor changes its status or opens an incident or an alert, so nobody is told when it goes down. Add one on the Criteria page.".to_string(),
        BreakKind::NobodyPaged => {
            if brk.fix == BreakFix::OnCallGuidedSetup {
                "Nobody is paged: this project has no on-call policy yet. Set up paging to make one that pages someone for every new incident and alert.".to_string()
            } else {
                let records = records_word(brk.record_kind);
                format!("Nobody is paged: no on-call rule matches {records} from this monitor, and its criteria names no on-call policy. Add an on-call rule for {records}.")
            }
        }
        BreakKind::OnlyIncidentsHaveRules => "Nobody is paged for this monitor's alerts: only incidents have on-call rules. Add an on-call rule for alerts, or have the criteria open an incident.".to_string(),
        BreakKind::EpisodePagesNobody => "Nobody is paged once this monitor's alerts are in an episode: their grouping rule notifies on the episode instead of each alert, and no on-call policy runs for the episode. Add an on-call policy to the grouping rule, or an on-call rule for alert episodes.".to_string(),
        BreakKind::PolicyHasNoLevels => format!("{policy} has no escalation rules, so it pages nobody. Add people, a team or a schedule to it."),
        BreakKind::PolicyReachesNobody => format!("{policy} reaches nobody right now: its first escalation rule has nobody on call. Add people to it, or put someone on its schedule."),
        BreakKind::PolicyLaterLevelReachesNobody => format!(
            "{policy} reaches nobody right now in escalation level {}: nobody is on call there. Add people to it, or put someone on its schedule.",
            brk.level_order.filter(|order| *order != 0).unwrap_or(2)
        ),
        BreakKind::PolicyBrokenRepeatLoop => format!("{policy} has repeat turned on with 0 repeats, so it stops after one pass. Set how many times to repeat, or turn repeat off."),
        BreakKind::PersonUnreachable => format!(
            "{} {}, so a page won't reach them.",
            brk.user_name
                .as_deref()
                .filter(|name| !name.is_empty())
                .unwrap_or("Someone this policy pages"),
            brk.problem.unwrap_or(PersonProblem::NoVerifiedMethod).clause()
        ),
        BreakKind::ChannelOff => {
            let channel = match brk.channel {
                Some(BreakChannel::Page(channel)) => channel.name(),
                Some(BreakChannel::Server(channel)) => channel.as_str(),
                None => "a channel",
            };
            format!(
                "{} is off in this project, so pages that use it are not sent. A Project Owner, a Billing Admin or someone with Manage Billing can turn it on in Project Settings > Notifications > Notification Channels.",
                capitalize_first(channel)
            )
        }
        BreakKind::NoBalance => "This project has no balance left for SMS and calls, so they are not sent. Add balance, or turn on auto-recharge, in Billing.".to_string(),
        BreakKind::ServerCannotSend => match brk.channel {
            Some(BreakChannel::Server(ServerChannel::Email)) => "This server can't send email yet, so owners are not emailed and email pages are not sent. An admin of the server sets up email in the Admin Dashboard.".to_string(),
            Some(BreakChannel::Server(ServerChannel::Call)) => "This server can't make phone calls yet, so call pages are not sent. An admin of the server sets up Twilio in the Admin Dashboard.".to_string(),
            Some(BreakChannel::Server(ServerChannel::Push)) => "Push notifications are turned off on this server, so push pages are not sent. An admin of the server can turn them on in the Admin Dashboard, under Settings > Push Notifications.".to_string(),
            _ => "This server can't send SMS yet, so SMS pages are not sent. An admin of the server sets up Twilio in the Admin Dashboard.".to_string(),
        },
    }
}

/// The text with its first character upper-cased (`charAt(0).toUpperCase()`).
pub fn capitalize_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Whether a level reaches nobody only because the schedules it pages are in their off hours
/// (`isReachingNobodyOnlyInOffHours`): nobody is meant to be on call, and a page waits.
pub fn is_reaching_nobody_only_in_off_hours(not_paged: &[NotPaged]) -> bool {
    !not_paged.is_empty()
        && not_paged
            .iter()
            .all(|reason| reason.code() == NotPagedCode::OffHours)
}

/// What a monitor's breaks are worked out from besides its chain (`WhoIsToldProjectFacts`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProjectFacts {
    /// Enabled incident on-call rules.
    pub project_has_incident_on_call_rules: bool,
    /// Enabled alert on-call rules, or alert episode on-call rules while an alert grouping rule
    /// opens episodes for them.
    pub project_has_alert_on_call_rules: bool,
    /// An on-call policy in service.
    pub project_has_on_call_policies: bool,
}

/// A monitor's chain (`WhoIsToldResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WhoIsToldResult {
    /// The monitor.
    pub monitor_id: String,
    pub monitor_name: String,
    /// Each criteria that does something, in the order they are checked.
    pub criteria: Vec<Criteria>,
    /// The channels everything goes out by.
    pub channels: Channels,
    /// Where it breaks.
    pub breaks: Vec<Break>,
    /// What the breaks were worked out from, so a reader's can be again.
    pub facts: ProjectFacts,
}

impl WhoIsToldResult {
    /// Every incident and alert it opens, and what an alert declares (`getAllEvents`).
    pub fn all_events(&self) -> impl Iterator<Item = &Event> {
        self.criteria.iter().flat_map(|item| {
            item.events.iter().flat_map(|event| {
                std::iter::once(event).chain(
                    event
                        .declares
                        .as_ref()
                        .map(|declares| declares.incident.as_ref()),
                )
            })
        })
    }
}

/// Every incident and alert of the chain, in the order a reader meets them, without those that
/// `is_hidden` hides from them (`getChainEvents`).
fn chain_events<'a>(
    criteria: &'a [Criteria],
    is_hidden: &dyn Fn(Readership<'_>) -> bool,
) -> Vec<&'a Event> {
    let mut events = Vec::new();
    for item in criteria {
        for event in &item.events {
            if is_hidden(event.readership()) {
                continue;
            }
            events.push(event);
            if let Some(declared) = event.declares.as_ref().map(|d| d.incident.as_ref()) {
                if !is_hidden(declared.readership()) {
                    events.push(declared);
                }
            }
        }
    }
    events
}

/// Every break in a monitor's chain, each once, in the order a reader meets them
/// (`getWhoIsToldBreaks`): what the criteria do, then each policy and its people, then the
/// project's and the server's channels. Alerts whose grouping rule notifies on their episode
/// instead are a break when no policy runs for the episode, whatever their own policies are:
/// nobody is paged for one that is in it. `is_hidden` leaves out a private incident, alert or
/// episode that is not the reader's to see: nothing it would page is their break. A record that
/// they may see is not said to page nobody while one that is hidden from them may page for it.
pub fn get_breaks(
    criteria: &[Criteria],
    channels: &Channels,
    facts: &ProjectFacts,
    is_hidden: &dyn Fn(Readership<'_>) -> bool,
) -> Vec<Break> {
    let mut breaks: Vec<Break> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut add = |mut brk: Break| {
        if seen.insert(brk.key()) {
            brk.message = break_message(&brk);
            breaks.push(brk);
        }
    };

    // A status with no name changes nothing said (`Boolean(item.statusName)`).
    let does_anything = criteria.iter().any(|item| {
        item.status_name
            .as_deref()
            .is_some_and(|name| !name.is_empty())
            || !item.events.is_empty()
    });
    if !does_anything {
        add(Break::new(
            BreakKind::NothingHappens,
            BreakFix::MonitorCriteria,
        ));
    }

    let events = chain_events(criteria, is_hidden);
    for event in &events {
        // The incident an alert becomes: an alert whose incident pages somebody is not "nobody
        // is paged".
        let declared_incident_pages = event.declares.as_ref().is_some_and(|declares| {
            let incident = &declares.incident;
            !is_hidden(incident.readership()) && !incident.policies_told(is_hidden).is_empty()
        });
        let policies = event.policies_told(is_hidden);
        let may_page_unseen = event.may_page_unseen(is_hidden);
        let silent_in_its_episode = || {
            let mut brk = Break::new(BreakKind::EpisodePagesNobody, BreakFix::AlertGroupingRules);
            brk.record_kind = Some(event.kind);
            brk
        };
        if policies.is_empty() {
            let is_declared_incident = events.iter().any(|other| {
                other
                    .declares
                    .as_ref()
                    .is_some_and(|declares| std::ptr::eq(declares.incident.as_ref(), *event))
            });
            if is_declared_incident || declared_incident_pages {
                continue;
            }
            let fix = if !facts.project_has_on_call_policies {
                BreakFix::OnCallGuidedSetup
            } else if may_page_unseen {
                continue;
            } else if event.is_left_to_episode() {
                // No on-call rule for alerts would page anybody for it.
                add(silent_in_its_episode());
                continue;
            } else if event.kind == RecordKind::Alert
                && facts.project_has_incident_on_call_rules
                && !facts.project_has_alert_on_call_rules
            {
                let mut brk = Break::new(
                    BreakKind::OnlyIncidentsHaveRules,
                    BreakFix::AlertOnCallRules,
                );
                brk.record_kind = Some(event.kind);
                add(brk);
                continue;
            } else if event.kind == RecordKind::Alert {
                BreakFix::AlertOnCallRules
            } else {
                BreakFix::IncidentOnCallRules
            };
            let mut brk = Break::new(BreakKind::NobodyPaged, fix);
            brk.record_kind = Some(event.kind);
            add(brk);
            continue;
        }
        // Its own policies page it only until it is in an episode.
        if event.is_silent_in_its_episode() && !declared_incident_pages && !may_page_unseen {
            add(silent_in_its_episode());
        }
        for policy in policies {
            if policy.level_count == 0 {
                add(Break::of_policy(BreakKind::PolicyHasNoLevels, policy));
                continue;
            }
            if policy.people.is_empty() && !is_reaching_nobody_only_in_off_hours(&policy.not_paged)
            {
                add(Break::of_policy(BreakKind::PolicyReachesNobody, policy));
            }
            let unreachable = |person: &Person| {
                let mut brk = Break::of_policy(BreakKind::PersonUnreachable, policy);
                brk.fix = BreakFix::OnCallReadiness;
                brk.user_id = Some(person.user_id.clone());
                brk.user_name = Some(person.name.clone()).filter(|name| !name.is_empty());
                brk.problem = person.problem;
                brk
            };
            for person in &policy.people {
                // Reached only by channels that are off: the switch's break, told once below.
                if person.is_reachable || person.problem == Some(PersonProblem::ChannelsOff) {
                    continue;
                }
                add(unreachable(person));
            }
            for level in &policy.later_levels {
                if level.people.is_empty() {
                    if is_reaching_nobody_only_in_off_hours(&level.not_paged) {
                        continue;
                    }
                    let mut brk =
                        Break::of_policy(BreakKind::PolicyLaterLevelReachesNobody, policy);
                    brk.level_order = Some(level.order);
                    add(brk);
                    continue;
                }
                for person in &level.people {
                    if person.is_reachable || person.problem == Some(PersonProblem::ChannelsOff) {
                        continue;
                    }
                    add(unreachable(person));
                }
            }
            if policy.repeat_policy.is_some_and(|repeat| repeat.is_broken) {
                add(Break::of_policy(BreakKind::PolicyBrokenRepeatLoop, policy));
            }
        }
    }

    // The switches, for a channel some page would use or that all of somebody's rules go through.
    let mut wanted: HashSet<Channel> = HashSet::new();
    let mut used: HashSet<Channel> = HashSet::new();
    for event in &events {
        for policy in event.policies_told(is_hidden) {
            for person in policy.all_people() {
                used.extend(person.channels.iter().copied());
                wanted.extend(person.channels_off.iter().copied());
                if person.problem == Some(PersonProblem::ChannelsOff) {
                    wanted.extend(person.channels.iter().copied());
                }
            }
        }
    }
    for channel in channels_switched_off(channels) {
        if wanted.contains(&channel) {
            let mut brk = Break::new(BreakKind::ChannelOff, BreakFix::ProjectNotificationSettings);
            brk.channel = Some(BreakChannel::Page(channel));
            add(brk);
        }
    }

    // OneUptime Cloud: SMS and calls paid from an empty balance.
    if channels.is_billing_enabled {
        let pays_for_sms = used.contains(&Channel::Sms) && !channels.has_own_twilio_for_sms;
        let pays_for_calls = used.contains(&Channel::Call) && !channels.has_own_twilio_for_calls;
        let pays_for_others =
            used.contains(&Channel::WhatsApp) || used.contains(&Channel::Telegram);
        if (pays_for_sms || pays_for_calls || pays_for_others)
            && channels.is_auto_recharge_on != Some(true)
            && channels.balance_in_usd_cents.unwrap_or(0) <= 0
        {
            add(Break::new(BreakKind::NoBalance, BreakFix::ProjectBilling));
        }
    }

    // Self-hosted: what the server can't send yet, or has turned off.
    let server = |channel: ServerChannel| {
        let mut brk = Break::new(BreakKind::ServerCannotSend, BreakFix::ServerSettings);
        brk.channel = Some(BreakChannel::Server(channel));
        brk
    };
    if channels.is_push_off && wanted.contains(&Channel::Push) {
        add(server(ServerChannel::Push));
    }
    let emails_anybody = does_anything || used.contains(&Channel::Email);
    if channels.server_can_send_email == Some(false) && emails_anybody {
        add(server(ServerChannel::Email));
    }
    if channels.server_can_send_sms == Some(false)
        && used.contains(&Channel::Sms)
        && !channels.has_own_twilio_for_sms
    {
        add(server(ServerChannel::Sms));
    }
    if channels.server_can_call == Some(false)
        && used.contains(&Channel::Call)
        && !channels.has_own_twilio_for_calls
    {
        add(server(ServerChannel::Call));
    }
    breaks
}

/// A chain's breaks as one reader is told them (`getWhoIsToldBreaksForReader`): worked out again
/// without the records hidden from them.
pub fn breaks_for_reader(
    result: &WhoIsToldResult,
    is_hidden: &dyn Fn(Readership<'_>) -> bool,
) -> Vec<Break> {
    get_breaks(&result.criteria, &result.channels, &result.facts, is_hidden)
}

/// Whether any record a chain would open is hidden from the reader (`hasWhoIsToldHiddenEvent`):
/// an incident, an alert, or an episode of one.
pub fn has_hidden_event(
    result: &WhoIsToldResult,
    is_hidden: &dyn Fn(Readership<'_>) -> bool,
) -> bool {
    let mut records = result.all_events().flat_map(Event::readerships);
    records.any(is_hidden)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};

    const POLICY_ID: &str = "6810aaaa-0000-4000-8000-000000000001";
    const OTHER_POLICY_ID: &str = "6810aaaa-0000-4000-8000-000000000002";
    const ANA: &str = "6810cccc-0000-4000-8000-000000000001";
    const BEN: &str = "6810cccc-0000-4000-8000-000000000002";

    fn channels() -> Channels {
        Channels {
            is_sms_on: true,
            is_call_on: true,
            is_whatsapp_on: true,
            is_telegram_on: true,
            server_can_send_email: Some(true),
            server_can_send_sms: Some(true),
            server_can_call: Some(true),
            ..Channels::default()
        }
    }

    fn person() -> Person {
        Person {
            user_id: ANA.to_string(),
            name: "Ana Lopez".to_string(),
            reached_through: None,
            channels: vec![Channel::Email],
            channels_at_once: vec![Channel::Email],
            is_fallback: false,
            is_reachable: true,
            problem: None,
            channels_off: Vec::new(),
        }
    }

    fn policy() -> Policy {
        Policy {
            id: POLICY_ID.to_string(),
            name: "Primary".to_string(),
            is_named_by_criteria: false,
            rule_ids: vec!["rule".to_string()],
            pages_at_once: true,
            level_count: 1,
            people: vec![person()],
            not_paged: Vec::new(),
            later_levels: Vec::new(),
            repeat_policy: None,
        }
    }

    fn event(kind: RecordKind, policies: Vec<Policy>) -> Event {
        Event {
            policies,
            ..Event::new(kind)
        }
    }

    fn criteria(events: Vec<Event>) -> Criteria {
        Criteria {
            status_name: Some("Offline".to_string()),
            events,
        }
    }

    fn facts(incident_rules: bool, alert_rules: bool, policies: bool) -> ProjectFacts {
        ProjectFacts {
            project_has_incident_on_call_rules: incident_rules,
            project_has_alert_on_call_rules: alert_rules,
            project_has_on_call_policies: policies,
        }
    }

    fn breaks_of(criteria: &[Criteria], channels: &Channels) -> Vec<Break> {
        get_breaks(criteria, channels, &facts(true, true, true), &|_| false)
    }

    fn kinds(breaks: &[Break]) -> Vec<BreakKind> {
        breaks.iter().map(|brk| brk.kind).collect()
    }

    fn method(channel: Channel, is_verified: bool) -> RuleMethod {
        RuleMethod {
            channel,
            is_verified,
            is_undelivered: false,
            waits: false,
        }
    }

    fn reach(
        rule_methods: &[RuleMethod],
        has_no_rule: bool,
        fallback_channels: &[Channel],
        channels_off: &[Channel],
    ) -> PersonReach {
        person_reach(&PersonReachInputs {
            rule_methods,
            has_no_rule,
            is_opted_out: false,
            fallback_channels,
            undelivered_fallback_channels: &[],
            verified_channels: &[],
            is_fallback_enabled: true,
            channels_off,
        })
    }

    #[test]
    fn a_page_reaches_a_person_by_the_verified_methods_of_their_rules_each_channel_once() {
        let methods = [
            method(Channel::Sms, true),
            method(Channel::Email, true),
            method(Channel::Call, false),
            method(Channel::Sms, true),
        ];
        assert_eq!(
            reach(&methods, false, &[], &[]),
            PersonReach {
                channels: vec![Channel::Sms, Channel::Email],
                channels_at_once: vec![Channel::Sms, Channel::Email],
                is_fallback: false,
                channels_off: Vec::new(),
                is_reachable: true,
                problem: None,
            }
        );
        // With rules but none verified, nobody is reached.
        assert_eq!(
            reach(&[method(Channel::Call, false)], false, &[], &[]).problem,
            Some(PersonProblem::NoVerifiedMethod)
        );
        // A channel the project switched off sends nothing; the others still do.
        assert_eq!(
            reach(&methods, false, &[], &[Channel::Sms]).channels,
            vec![Channel::Email]
        );
        // Reached only by switched-off channels: nobody, and the channels kept to name.
        assert_eq!(
            reach(&[method(Channel::Sms, true)], false, &[], &[Channel::Sms]),
            PersonReach {
                channels: vec![Channel::Sms],
                channels_at_once: Vec::new(),
                is_fallback: false,
                channels_off: vec![Channel::Sms],
                is_reachable: false,
                problem: Some(PersonProblem::ChannelsOff),
            }
        );
    }

    #[test]
    fn the_first_notifications_go_out_by_the_methods_of_rules_that_wait_no_minutes() {
        let waiting = |channel: Channel| RuleMethod {
            waits: true,
            ..method(channel, true)
        };
        let undelivered = RuleMethod {
            is_undelivered: true,
            ..method(Channel::WhatsApp, true)
        };
        let methods = [
            method(Channel::Push, true),
            method(Channel::Slack, false),
            undelivered,
            method(Channel::Telegram, true),
            waiting(Channel::Sms),
            waiting(Channel::Push),
        ];
        let reached = reach(&methods, false, &[], &[Channel::Telegram]);
        assert_eq!(reached.channels, vec![Channel::Push, Channel::Sms]);
        assert_eq!(reached.channels_at_once, vec![Channel::Push]);
        // Reached, but only after a wait: nothing goes out at once.
        let later = reach(&[waiting(Channel::Sms)], false, &[], &[]);
        assert!(later.is_reachable);
        assert_eq!(later.channels_at_once, Vec::<Channel>::new());
    }

    #[test]
    fn a_channel_sends_now_unless_it_is_off_or_the_server_or_the_balance_cannot() {
        let at_home = channels();
        for channel in Channel::ALL {
            assert!(can_channel_send_now(*channel, &at_home), "{channel:?}");
        }
        let off = Channels {
            is_telegram_on: false,
            ..channels()
        };
        assert!(!can_channel_send_now(Channel::Telegram, &off));
        let bare = Channels {
            server_can_send_email: Some(false),
            server_can_send_sms: Some(false),
            server_can_call: Some(false),
            ..channels()
        };
        for channel in [Channel::Email, Channel::Sms, Channel::Call] {
            assert!(!can_channel_send_now(channel, &bare), "{channel:?}");
        }
        assert!(can_channel_send_now(Channel::Push, &bare));
        let own_twilio = Channels {
            has_own_twilio_for_sms: true,
            has_own_twilio_for_calls: true,
            ..bare
        };
        assert!(can_channel_send_now(Channel::Sms, &own_twilio));
        assert!(can_channel_send_now(Channel::Call, &own_twilio));
        // OneUptime Cloud: what is paid needs a balance, or one that recharges itself.
        let empty = Channels {
            is_billing_enabled: true,
            balance_in_usd_cents: Some(0),
            is_auto_recharge_on: Some(false),
            server_can_send_email: None,
            server_can_send_sms: None,
            server_can_call: None,
            ..channels()
        };
        for channel in [
            Channel::Sms,
            Channel::Call,
            Channel::WhatsApp,
            Channel::Telegram,
        ] {
            assert!(!can_channel_send_now(channel, &empty), "{channel:?}");
        }
        assert!(can_channel_send_now(Channel::Email, &empty));
        let recharging = Channels {
            is_auto_recharge_on: Some(true),
            ..empty
        };
        assert!(can_channel_send_now(Channel::Call, &recharging));
    }

    #[test]
    fn with_no_rule_a_page_goes_to_what_the_fallback_picks_unless_it_is_off_or_they_opted_out() {
        assert_eq!(
            reach(&[], true, &[Channel::Email, Channel::Push], &[]),
            PersonReach {
                channels: vec![Channel::Email, Channel::Push],
                channels_at_once: vec![Channel::Email, Channel::Push],
                is_fallback: true,
                channels_off: Vec::new(),
                is_reachable: true,
                problem: None,
            }
        );
        let inputs = |is_opted_out: bool, is_fallback_enabled: bool| PersonReachInputs {
            rule_methods: &[],
            has_no_rule: true,
            is_opted_out,
            fallback_channels: &[Channel::Email],
            undelivered_fallback_channels: &[],
            verified_channels: &[Channel::Email],
            is_fallback_enabled,
            channels_off: &[],
        };
        assert_eq!(
            person_reach(&inputs(true, true)).problem,
            Some(PersonProblem::OptedOut)
        );
        assert_eq!(
            person_reach(&inputs(false, false)).problem,
            Some(PersonProblem::NoRuleNoFallback)
        );
        // The fallback picks nothing as their only method's channel is off: that switch is the
        // break, as for a rule.
        let switched = person_reach(&PersonReachInputs {
            rule_methods: &[],
            has_no_rule: true,
            is_opted_out: false,
            fallback_channels: &[],
            undelivered_fallback_channels: &[],
            verified_channels: &[Channel::Sms, Channel::Sms],
            is_fallback_enabled: true,
            channels_off: &[Channel::Sms],
        });
        assert_eq!(
            switched,
            PersonReach {
                channels: vec![Channel::Sms],
                channels_at_once: Vec::new(),
                is_fallback: true,
                channels_off: Vec::new(),
                is_reachable: false,
                problem: Some(PersonProblem::ChannelsOff),
            }
        );
        // Nothing verified: unreachable, with no verified method.
        assert_eq!(
            reach(&[], true, &[], &[]),
            PersonReach {
                channels: Vec::new(),
                channels_at_once: Vec::new(),
                is_fallback: true,
                channels_off: Vec::new(),
                is_reachable: false,
                problem: Some(PersonProblem::NoVerifiedMethod),
            }
        );
    }

    #[test]
    fn a_page_whose_rules_all_go_through_channels_that_are_off_goes_to_what_the_fallback_picks() {
        let by = |rules: &[RuleMethod], off: Channel, is_opted_out: bool, is_fallback: bool| {
            person_reach(&PersonReachInputs {
                rule_methods: rules,
                has_no_rule: false,
                is_opted_out,
                fallback_channels: &[Channel::Email],
                undelivered_fallback_channels: &[],
                verified_channels: &[Channel::Email, off],
                is_fallback_enabled: is_fallback,
                channels_off: &[off],
            })
        };
        for off in [
            Channel::Sms,
            Channel::Call,
            Channel::WhatsApp,
            Channel::Telegram,
            Channel::Push,
        ] {
            let rule = method(off, true);
            let fallen_back = PersonReach {
                channels: vec![Channel::Email],
                channels_at_once: vec![Channel::Email],
                is_fallback: true,
                channels_off: vec![off],
                is_reachable: true,
                problem: None,
            };
            assert_eq!(by(&[rule], off, false, true), fallen_back, "{off:?}");
            // The rule counts for more than an opt-out beside it.
            assert_eq!(by(&[rule], off, true, true), fallen_back, "{off:?}");
            // The project pages people by their rules alone: nobody, and the switch is why.
            let by_rules_alone = by(&[rule], off, false, false);
            assert_eq!(by_rules_alone.problem, Some(PersonProblem::ChannelsOff));
            assert_eq!(by_rules_alone.channels, vec![off]);
            // Beside a rule that can send the page: by that one, and no fallback.
            let beside = by(&[rule, method(Channel::Slack, true)], off, false, true);
            assert_eq!(beside.channels, vec![Channel::Slack], "{off:?}");
            assert!(!beside.is_fallback);
            assert_eq!(beside.channels_off, Vec::new());
        }
        // Rules by methods that are not verified send nothing either, and no switch is why.
        let unverified = [method(Channel::Call, false)];
        let fallen_back = by(&unverified, Channel::Sms, false, true);
        assert_eq!(fallen_back.channels, vec![Channel::Email]);
        assert_eq!(fallen_back.channels_off, Vec::new());
        assert_eq!(
            by(&unverified, Channel::Sms, true, true).problem,
            Some(PersonProblem::OptedOut)
        );
    }

    #[test]
    fn a_number_whose_last_pages_were_not_delivered_reaches_nobody() {
        let undelivered = RuleMethod {
            channel: Channel::Sms,
            is_verified: true,
            is_undelivered: true,
            waits: false,
        };
        assert_eq!(
            reach(&[undelivered], false, &[], &[]),
            PersonReach {
                channels: vec![Channel::Sms],
                channels_at_once: Vec::new(),
                is_fallback: false,
                channels_off: Vec::new(),
                is_reachable: false,
                problem: Some(PersonProblem::PagesNotDelivered),
            }
        );
        // A second number on the same channel still delivered: texted, and reached.
        assert_eq!(
            reach(&[undelivered, method(Channel::Sms, true)], false, &[], &[]).channels,
            vec![Channel::Sms]
        );
        // Another method still delivered: reached, and by it alone.
        let both = reach(
            &[undelivered, method(Channel::Email, true)],
            false,
            &[],
            &[],
        );
        assert!(both.is_reachable);
        assert_eq!(both.channels, vec![Channel::Email]);
        // No rule, and the fallback's one pick is such a number.
        let fallback = person_reach(&PersonReachInputs {
            rule_methods: &[],
            has_no_rule: true,
            is_opted_out: false,
            fallback_channels: &[Channel::Sms],
            undelivered_fallback_channels: &[Channel::Sms],
            verified_channels: &[Channel::Sms],
            is_fallback_enabled: true,
            channels_off: &[],
        });
        assert_eq!(fallback.problem, Some(PersonProblem::PagesNotDelivered));
        assert!(fallback.is_fallback);
    }

    #[test]
    fn a_chain_that_reaches_somebody_has_no_break() {
        assert_eq!(
            breaks_of(
                &[criteria(vec![event(RecordKind::Incident, vec![policy()])])],
                &channels()
            ),
            Vec::new()
        );
    }

    #[test]
    fn a_monitor_whose_criteria_do_nothing_tells_nobody_and_a_status_change_is_something() {
        let nothing = breaks_of(&[], &channels());
        assert_eq!(kinds(&nothing), vec![BreakKind::NothingHappens]);
        assert_eq!(nothing[0].fix, BreakFix::MonitorCriteria);
        assert_eq!(
            nothing[0].message,
            "No criteria of this monitor changes its status or opens an incident or an alert, so nobody is told when it goes down. Add one on the Criteria page."
        );
        assert_eq!(breaks_of(&[criteria(Vec::new())], &channels()), Vec::new());
        // A status with no name says nothing changes.
        let unnamed = Criteria {
            status_name: Some(String::new()),
            events: Vec::new(),
        };
        assert_eq!(
            kinds(&breaks_of(&[unnamed], &channels())),
            vec![BreakKind::NothingHappens]
        );
    }

    #[test]
    fn what_pages_nobody_is_said_by_what_is_missing_a_rule_alert_rules_or_a_first_policy() {
        let incident = [criteria(vec![event(RecordKind::Incident, Vec::new())])];
        let alert = [criteria(vec![event(RecordKind::Alert, Vec::new())])];
        let none = |items: &[Criteria], facts: ProjectFacts| {
            get_breaks(items, &channels(), &facts, &|_| false)
        };
        let brk = &none(&incident, facts(false, false, true))[0];
        assert_eq!(
            (brk.kind, brk.fix, brk.record_kind),
            (
                BreakKind::NobodyPaged,
                BreakFix::IncidentOnCallRules,
                Some(RecordKind::Incident)
            )
        );
        assert_eq!(
            brk.message,
            "Nobody is paged: no on-call rule matches incidents from this monitor, and its criteria names no on-call policy. Add an on-call rule for incidents."
        );
        let brk = &none(&alert, facts(true, false, true))[0];
        assert_eq!(
            (brk.kind, brk.fix),
            (
                BreakKind::OnlyIncidentsHaveRules,
                BreakFix::AlertOnCallRules
            )
        );
        let brk = &none(&alert, facts(false, false, true))[0];
        assert_eq!(
            (brk.kind, brk.fix),
            (BreakKind::NobodyPaged, BreakFix::AlertOnCallRules)
        );
        // No on-call policy yet: the policy is what is missing, for incidents and alerts.
        let brk = &none(&alert, facts(true, false, false))[0];
        assert_eq!(
            (brk.kind, brk.fix),
            (BreakKind::NobodyPaged, BreakFix::OnCallGuidedSetup)
        );
        assert_eq!(
            brk.message,
            "Nobody is paged: this project has no on-call policy yet. Set up paging to make one that pages someone for every new incident and alert."
        );
        // The same break met twice is said once.
        let twice = [
            criteria(vec![event(RecordKind::Incident, Vec::new())]),
            criteria(vec![event(RecordKind::Incident, Vec::new())]),
        ];
        assert_eq!(none(&twice, facts(true, true, true)).len(), 1);
    }

    #[test]
    fn a_policy_s_levels_are_breaks_when_they_reach_nobody_and_off_hours_are_not() {
        let no_levels = Policy {
            level_count: 0,
            people: Vec::new(),
            ..policy()
        };
        let brk = &breaks_of(
            &[criteria(vec![event(RecordKind::Incident, vec![no_levels])])],
            &channels(),
        )[0];
        assert_eq!(
            (brk.kind, brk.policy_id.as_deref()),
            (BreakKind::PolicyHasNoLevels, Some(POLICY_ID))
        );
        assert_eq!(
            brk.message,
            "On-call policy Primary has no escalation rules, so it pages nobody. Add people, a team or a schedule to it."
        );
        let nobody = Policy {
            people: Vec::new(),
            not_paged: vec![NotPaged::NobodyOnCall("Nights".to_string())],
            ..policy()
        };
        assert_eq!(
            kinds(&breaks_of(
                &[criteria(vec![event(RecordKind::Incident, vec![nobody])])],
                &channels()
            )),
            vec![BreakKind::PolicyReachesNobody]
        );
        let closed = NotPaged::OffHours("Office".to_string(), DateTime::<Utc>::UNIX_EPOCH);
        let off_hours = Policy {
            people: Vec::new(),
            not_paged: vec![closed.clone()],
            later_levels: vec![
                EscalationLevel {
                    order: 2,
                    not_paged: vec![closed.clone()],
                    ..EscalationLevel::default()
                },
                EscalationLevel {
                    order: 3,
                    not_paged: vec![closed, NotPaged::TeamHasNoMembers("Ops".to_string())],
                    ..EscalationLevel::default()
                },
            ],
            repeat_policy: Some(RepeatPolicy {
                is_enabled: true,
                repeat_times: 0,
                is_broken: true,
            }),
            ..policy()
        };
        let breaks = breaks_of(
            &[criteria(vec![event(RecordKind::Incident, vec![off_hours])])],
            &channels(),
        );
        assert_eq!(
            kinds(&breaks),
            vec![
                BreakKind::PolicyLaterLevelReachesNobody,
                BreakKind::PolicyBrokenRepeatLoop
            ]
        );
        assert_eq!(breaks[0].level_order, Some(3));
        assert_eq!(
            breaks[0].message,
            "On-call policy Primary reaches nobody right now in escalation level 3: nobody is on call there. Add people to it, or put someone on its schedule."
        );
        assert_eq!(
            breaks[1].message,
            "On-call policy Primary has repeat turned on with 0 repeats, so it stops after one pass. Set how many times to repeat, or turn repeat off."
        );
    }

    #[test]
    fn a_person_who_can_t_be_paged_is_named_and_one_reached_only_by_switched_off_channels_is_the_switch(
    ) {
        let unreachable = Person {
            user_id: BEN.to_string(),
            name: "Ben".to_string(),
            channels: Vec::new(),
            is_reachable: false,
            problem: Some(PersonProblem::NoVerifiedMethod),
            ..person()
        };
        let switched = Person {
            channels: vec![Channel::Sms],
            is_reachable: false,
            problem: Some(PersonProblem::ChannelsOff),
            ..person()
        };
        let paging = Policy {
            people: vec![person(), unreachable, switched],
            ..policy()
        };
        let mut off = channels();
        off.is_sms_on = false;
        let breaks = breaks_of(
            &[criteria(vec![event(RecordKind::Incident, vec![paging])])],
            &off,
        );
        assert_eq!(
            kinds(&breaks),
            vec![BreakKind::PersonUnreachable, BreakKind::ChannelOff]
        );
        assert_eq!(breaks[0].user_id.as_deref(), Some(BEN));
        assert_eq!(breaks[0].fix, BreakFix::OnCallReadiness);
        assert_eq!(
            breaks[0].message,
            "Ben has no verified notification method, so a page won't reach them."
        );
        assert_eq!(breaks[1].channel, Some(BreakChannel::Page(Channel::Sms)));
        assert_eq!(
            breaks[1].message,
            "SMS is off in this project, so pages that use it are not sent. A Project Owner, a Billing Admin or someone with Manage Billing can turn it on in Project Settings > Notifications > Notification Channels."
        );
        // Somebody whose rules all go through it, and whom the fallback still reaches.
        let falls_back = |off: Channel| Policy {
            people: vec![Person {
                is_fallback: true,
                channels_off: vec![off],
                ..person()
            }],
            ..policy()
        };
        let by_sms = event(RecordKind::Incident, vec![falls_back(Channel::Sms)]);
        let told = breaks_of(&[criteria(vec![by_sms])], &off);
        assert_eq!(kinds(&told), vec![BreakKind::ChannelOff]);
        assert_eq!(told[0].message, breaks[1].message);
        // The same for push, which the server has off.
        let by_push = event(RecordKind::Incident, vec![falls_back(Channel::Push)]);
        let by_push = [criteria(vec![by_push])];
        assert_eq!(breaks_of(&by_push, &channels()), Vec::new());
        let push_off = Channels {
            is_push_off: true,
            ..channels()
        };
        assert!(!can_channel_send_now(Channel::Push, &push_off));
        let told = breaks_of(&by_push, &push_off);
        assert_eq!(kinds(&told), vec![BreakKind::ServerCannotSend]);
        let push = BreakChannel::Server(ServerChannel::Push);
        assert_eq!(told[0].channel, Some(push));
        assert_eq!(
            told[0].message,
            "Push notifications are turned off on this server, so push pages are not sent. An admin of the server can turn them on in the Admin Dashboard, under Settings > Push Notifications."
        );
        // A channel switched off that no page would use is no break.
        assert_eq!(
            breaks_of(
                &[criteria(vec![event(RecordKind::Incident, vec![policy()])])],
                &off
            ),
            Vec::new()
        );
    }

    #[test]
    fn an_empty_balance_and_what_the_server_can_t_send_are_breaks_only_for_pages_that_use_them() {
        let texted = Policy {
            people: vec![Person {
                channels: vec![Channel::Sms, Channel::Call],
                ..person()
            }],
            ..policy()
        };
        let chain = [criteria(vec![event(RecordKind::Incident, vec![texted])])];
        let cloud = Channels {
            is_billing_enabled: true,
            balance_in_usd_cents: Some(0),
            is_auto_recharge_on: Some(false),
            server_can_send_email: None,
            server_can_send_sms: None,
            server_can_call: None,
            ..channels()
        };
        assert_eq!(
            kinds(&breaks_of(&chain, &cloud)),
            vec![BreakKind::NoBalance]
        );
        let recharging = Channels {
            is_auto_recharge_on: Some(true),
            ..cloud.clone()
        };
        assert_eq!(breaks_of(&chain, &recharging), Vec::new());
        let own_twilio = Channels {
            has_own_twilio_for_sms: true,
            has_own_twilio_for_calls: true,
            ..cloud
        };
        assert_eq!(breaks_of(&chain, &own_twilio), Vec::new());
        let server = Channels {
            server_can_send_email: Some(false),
            server_can_send_sms: Some(false),
            server_can_call: Some(false),
            ..channels()
        };
        let breaks = breaks_of(&chain, &server);
        assert_eq!(
            breaks
                .iter()
                .map(|brk| (brk.kind, brk.channel))
                .collect::<Vec<_>>(),
            vec![
                (
                    BreakKind::ServerCannotSend,
                    Some(BreakChannel::Server(ServerChannel::Email))
                ),
                (
                    BreakKind::ServerCannotSend,
                    Some(BreakChannel::Server(ServerChannel::Sms))
                ),
                (
                    BreakKind::ServerCannotSend,
                    Some(BreakChannel::Server(ServerChannel::Call))
                ),
            ]
        );
        assert_eq!(
            breaks[2].message,
            "This server can't make phone calls yet, so call pages are not sent. An admin of the server sets up Twilio in the Admin Dashboard."
        );
    }

    #[test]
    fn an_alert_whose_declared_incident_pages_somebody_is_no_break_and_the_incident_s_breaks_are() {
        let declares = |policies: Vec<Policy>| Declaration {
            rule: Rule {
                id: "declare".to_string(),
                name: "Declare".to_string(),
            },
            incident: Box::new(event(RecordKind::Incident, policies)),
        };
        let pages = Event {
            declares: Some(declares(vec![Policy {
                id: OTHER_POLICY_ID.to_string(),
                people: Vec::new(),
                not_paged: vec![NotPaged::NobodyOnCall("Nights".to_string())],
                ..policy()
            }])),
            ..event(RecordKind::Alert, Vec::new())
        };
        let breaks = get_breaks(
            &[criteria(vec![pages])],
            &channels(),
            &facts(true, false, true),
            &|_| false,
        );
        assert_eq!(kinds(&breaks), vec![BreakKind::PolicyReachesNobody]);
        assert_eq!(breaks[0].policy_id.as_deref(), Some(OTHER_POLICY_ID));
        // When the incident pages nobody either, the alert's break stays, said once.
        let neither = Event {
            declares: Some(declares(Vec::new())),
            ..event(RecordKind::Alert, Vec::new())
        };
        let breaks = get_breaks(
            &[criteria(vec![neither])],
            &channels(),
            &facts(true, true, true),
            &|_| false,
        );
        assert_eq!(kinds(&breaks), vec![BreakKind::NobodyPaged]);
        assert_eq!(breaks[0].record_kind, Some(RecordKind::Alert));
    }

    /// An alert with policies of its own, whose grouping rule opens an episode that pages
    /// `episode_policies`.
    fn grouped(own: Vec<Policy>, rule: GroupingRule, episode_policies: Vec<Policy>) -> Event {
        Event {
            grouping_rule: Some(GroupingRule {
                id: "group".to_string(),
                episode: Some(Episode {
                    policies: episode_policies,
                    ..Episode::default()
                }),
                ..rule
            }),
            ..event(RecordKind::Alert, own)
        }
    }

    /// A rule that notifies on its episode instead of each alert, once `records_to_open` of them
    /// are ongoing.
    fn on_its_episode(records_to_open: i64) -> GroupingRule {
        GroupingRule {
            records_to_open,
            notifies_on_episode_only: true,
            ..GroupingRule::default()
        }
    }

    #[test]
    fn an_episode_s_policies_page_too() {
        let grouped = grouped(Vec::new(), GroupingRule::default(), vec![policy()]);
        assert_eq!(
            breaks_of(&[criteria(vec![grouped])], &channels()),
            Vec::new()
        );
    }

    #[test]
    fn an_alert_is_left_to_an_episode_that_opens_with_it_and_notifies_instead() {
        let is_left = |rule: GroupingRule| grouped(vec![policy()], rule, Vec::new());
        assert!(is_left(on_its_episode(0)).is_left_to_episode());
        assert!(is_left(on_its_episode(1)).is_left_to_episode());
        assert!(!is_left(on_its_episode(2)).is_left_to_episode());
        assert!(!is_left(GroupingRule::default()).is_left_to_episode());
        assert!(!event(RecordKind::Alert, vec![policy()]).is_left_to_episode());
    }

    #[test]
    fn alerts_whose_episode_notifies_instead_and_pages_nobody_are_a_break() {
        let breaks = |event: Event, facts: ProjectFacts| {
            get_breaks(&[criteria(vec![event])], &channels(), &facts, &|_| false)
        };
        let every = || facts(true, true, true);
        // The episode pages somebody.
        let paged = grouped(Vec::new(), on_its_episode(0), vec![policy()]);
        assert_eq!(breaks(paged, every()), Vec::new());

        // It opens with the first alert: no on-call rule for alerts would help.
        for facts in [every(), facts(true, false, true)] {
            let silent = grouped(Vec::new(), on_its_episode(1), Vec::new());
            let found = breaks(silent, facts);
            assert_eq!(kinds(&found), vec![BreakKind::EpisodePagesNobody]);
            assert_eq!(
                (found[0].fix, found[0].record_kind),
                (BreakFix::AlertGroupingRules, Some(RecordKind::Alert))
            );
            assert_eq!(
                found[0].message,
                "Nobody is paged once this monitor's alerts are in an episode: their grouping rule notifies on the episode instead of each alert, and no on-call policy runs for the episode. Add an on-call policy to the grouping rule, or an on-call rule for alert episodes."
            );
        }
        // Without any on-call policy in the project, the policy is what is missing.
        let silent = grouped(Vec::new(), on_its_episode(1), Vec::new());
        let found = breaks(silent, facts(true, true, false));
        assert_eq!(
            (found.len(), found[0].kind, found[0].fix),
            (1, BreakKind::NobodyPaged, BreakFix::OnCallGuidedSetup)
        );

        // It opens with the third: the first two page by their own policy, which is judged too.
        let waits = grouped(vec![policy()], on_its_episode(3), Vec::new());
        assert_eq!(
            kinds(&breaks(waits, every())),
            vec![BreakKind::EpisodePagesNobody]
        );
        let no_levels = Policy {
            level_count: 0,
            people: Vec::new(),
            ..policy()
        };
        let waits = grouped(vec![no_levels], on_its_episode(3), Vec::new());
        assert_eq!(
            kinds(&breaks(waits, every())),
            vec![BreakKind::EpisodePagesNobody, BreakKind::PolicyHasNoLevels]
        );
        // With no policy of their own either, nobody is paged at all.
        let waits = grouped(Vec::new(), on_its_episode(3), Vec::new());
        assert_eq!(kinds(&breaks(waits, every())), vec![BreakKind::NobodyPaged]);
        // A rule that leaves each alert its own notifications breaks nothing.
        let each = grouped(vec![policy()], GroupingRule::default(), Vec::new());
        assert_eq!(breaks(each, every()), Vec::new());
    }

    #[test]
    fn alerts_that_become_an_incident_that_pages_somebody_need_no_page_of_their_episode() {
        for (records_to_open, own) in [(1, Vec::new()), (3, vec![policy()])] {
            let declares = |policies: Vec<Policy>| Event {
                declares: Some(Declaration {
                    rule: Rule {
                        id: "declare".to_string(),
                        name: "Declare".to_string(),
                    },
                    incident: Box::new(event(RecordKind::Incident, policies)),
                }),
                ..grouped(own.clone(), on_its_episode(records_to_open), Vec::new())
            };
            let breaks = |event: Event| breaks_of(&[criteria(vec![event])], &channels());
            assert_eq!(breaks(declares(vec![policy()])), Vec::new());
            assert_eq!(
                kinds(&breaks(declares(Vec::new()))),
                vec![BreakKind::EpisodePagesNobody]
            );
        }
    }

    #[test]
    fn a_private_record_hidden_from_a_reader_raises_no_break_of_theirs() {
        let hidden = Event {
            is_private: true,
            ..event(RecordKind::Incident, Vec::new())
        };
        let result = WhoIsToldResult {
            monitor_id: "m".to_string(),
            monitor_name: "Checkout".to_string(),
            criteria: vec![criteria(vec![hidden])],
            channels: channels(),
            breaks: Vec::new(),
            facts: facts(true, true, true),
        };
        let is_hidden = |record: Readership<'_>| record.is_private;
        assert!(has_hidden_event(&result, &is_hidden));
        assert_eq!(breaks_for_reader(&result, &is_hidden), Vec::new());
        assert!(!has_hidden_event(&result, &|_| false));
        assert_eq!(
            kinds(&breaks_for_reader(&result, &|_| false)),
            vec![BreakKind::NobodyPaged]
        );
    }

    /// `event`, with an episode that a privacy rule makes private.
    fn with_a_private_episode(mut event: Event) -> Event {
        let rule = event.grouping_rule.as_mut();
        if let Some(episode) = rule.and_then(|rule| rule.episode.as_mut()) {
            episode.is_private = true;
        }
        event
    }

    /// The breaks of what `event` opens: as a reader is told who may see all of it, and as one is
    /// from whom what is private is hidden.
    fn breaks_to_both(event: Event, channels: &Channels) -> [Vec<BreakKind>; 2] {
        let result = WhoIsToldResult {
            monitor_id: "m".to_string(),
            monitor_name: "Checkout".to_string(),
            criteria: vec![criteria(vec![event])],
            channels: channels.clone(),
            breaks: Vec::new(),
            facts: facts(true, true, true),
        };
        assert!(has_hidden_event(&result, &|record| record.is_private));
        [
            kinds(&breaks_for_reader(&result, &|_| false)),
            kinds(&breaks_for_reader(&result, &|record| record.is_private)),
        ]
    }

    #[test]
    fn a_private_episode_hidden_from_a_reader_raises_no_break_of_theirs() {
        let no_levels = || Policy {
            level_count: 0,
            people: Vec::new(),
            ..policy()
        };
        let texted = Policy {
            people: vec![Person {
                channels_off: vec![Channel::Sms],
                ..person()
            }],
            ..policy()
        };
        let no_sms = Channels {
            is_sms_on: false,
            ..channels()
        };
        let each = GroupingRule::default;
        for (own, rule, of_episode, seen, hidden) in [
            // What its policies break.
            (
                vec![policy()],
                each(),
                vec![Policy {
                    id: OTHER_POLICY_ID.to_string(),
                    ..no_levels()
                }],
                vec![BreakKind::PolicyHasNoLevels],
                Vec::new(),
            ),
            (
                vec![policy()],
                each(),
                vec![texted],
                vec![BreakKind::ChannelOff],
                Vec::new(),
            ),
            // That it pages nobody, whether or not it is told of instead of its alerts.
            (
                Vec::new(),
                each(),
                Vec::new(),
                vec![BreakKind::NobodyPaged],
                Vec::new(),
            ),
            (
                Vec::new(),
                on_its_episode(1),
                Vec::new(),
                vec![BreakKind::EpisodePagesNobody],
                Vec::new(),
            ),
            (
                vec![policy()],
                on_its_episode(3),
                Vec::new(),
                vec![BreakKind::EpisodePagesNobody],
                Vec::new(),
            ),
            // That it pages somebody: the record is not said to page nobody then either.
            (Vec::new(), each(), vec![policy()], Vec::new(), Vec::new()),
            // What the record's own policies break is theirs to see.
            (
                vec![no_levels()],
                each(),
                vec![policy()],
                vec![BreakKind::PolicyHasNoLevels],
                vec![BreakKind::PolicyHasNoLevels],
            ),
        ] {
            let event = with_a_private_episode(grouped(own, rule, of_episode));
            assert_eq!(
                breaks_to_both(event.clone(), &no_sms),
                [seen, hidden],
                "{event:?}"
            );
        }
    }

    #[test]
    fn a_project_without_an_on_call_policy_is_told_so_whatever_is_hidden() {
        let event =
            with_a_private_episode(grouped(Vec::new(), GroupingRule::default(), Vec::new()));
        let found = get_breaks(
            &[criteria(vec![event])],
            &channels(),
            &facts(false, false, false),
            &|record| record.is_private,
        );
        assert_eq!(
            (found.len(), found[0].kind, found[0].fix),
            (1, BreakKind::NobodyPaged, BreakFix::OnCallGuidedSetup)
        );
    }

    #[test]
    fn an_alert_is_not_said_to_page_nobody_while_its_incident_may_unseen_by_the_reader() {
        let declares = |incident: Event| Event {
            declares: Some(Declaration {
                rule: Rule {
                    id: "declare".to_string(),
                    name: "Declare".to_string(),
                },
                incident: Box::new(incident),
            }),
            ..event(RecordKind::Alert, Vec::new())
        };
        let private = |policies: Vec<Policy>| Event {
            is_private: true,
            ..event(RecordKind::Incident, policies)
        };
        let in_an_episode = |policies: Vec<Policy>| {
            with_a_private_episode(Event {
                kind: RecordKind::Incident,
                ..grouped(Vec::new(), GroupingRule::default(), policies)
            })
        };
        // The incident is hidden, or the episode it is grouped into is.
        for pages_nobody in [private(Vec::new()), in_an_episode(Vec::new())] {
            assert_eq!(
                breaks_to_both(declares(pages_nobody), &channels()),
                [vec![BreakKind::NobodyPaged], Vec::new()]
            );
        }
        for pages_somebody in [private(vec![policy()]), in_an_episode(vec![policy()])] {
            assert_eq!(
                breaks_to_both(declares(pages_somebody), &channels()),
                [Vec::new(), Vec::new()]
            );
        }
    }

    #[test]
    fn a_break_s_sentence_leaves_out_a_name_it_does_not_have() {
        let mut brk = Break::new(BreakKind::PolicyReachesNobody, BreakFix::OnCallPolicy);
        assert_eq!(
            break_message(&brk),
            "An on-call policy reaches nobody right now: its first escalation rule has nobody on call. Add people to it, or put someone on its schedule."
        );
        brk.kind = BreakKind::PersonUnreachable;
        brk.problem = Some(PersonProblem::PagesNotDelivered);
        assert_eq!(
            break_message(&brk),
            "Someone this policy pages is paged only where their last pages were not delivered, so a page won't reach them."
        );
        brk.kind = BreakKind::ChannelOff;
        brk.channel = Some(BreakChannel::Page(Channel::Call));
        assert!(break_message(&brk).starts_with("Phone call is off in this project"));
    }
}
