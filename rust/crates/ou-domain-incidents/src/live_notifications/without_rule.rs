//! A page that none of its person's notification rules can send: what the log says became of it
//! (`OnCallPageLine.ts`), and the emails to those who can change that, the owners of the policy
//! and the person (`OnCallNotificationAlertingService`).

use super::first_tries::{FirstTries, Tried};
use super::unusable::{Reader, UnusableMethod};
use super::{
    fit, DispatchChannel, LiveNotificationDispatcher, LoadedPageRow, RuleScope, PAGE_RULE_TYPES,
};
use crate::on_their_way;
use crate::paging_feed::channels::OnCallPageChannel;
use crate::paging_feed::text::{STEP_ERROR, STEP_NOTIFICATION_SENT, STEP_SKIPPED};
use crate::readiness::who_turns_on;
use ou_cache::{AtomicCacheBackend, CacheBackend, LocalCacheBackend};
use ou_notifications::email_log::EmailAbout;
use ou_notifications::email_service::{EmailSendOptions, MailService, OutgoingEmail};
use ou_notifications::email_templates::{EmailEnvelope, SafeHtml};
use ou_notifications::installation_brand;
use ou_notifications::rules::UserOnCallPageStatus;
use std::collections::HashSet;
use std::sync::LazyLock;
use std::time::Duration;
use uuid::Uuid;

/// What the log says when the project wants people paged by their own rules alone
/// (`NO_NOTIFICATION_RULES_STATUS_MESSAGE`).
const NO_RULES_MESSAGE: &str = "No notification rules found for this user. User should add the rules in User Settings > How to Reach Me.";

const OPTED_OUT_START: &str = "You have opted out of notifications for ";
const NO_RULE_START: &str = "No notification rule configured for ";
const EVERY_RULE_START: &str = "Every notification rule for ";
const CHANNELS_OFF: &str = " goes through a channel that is switched off (";
const UNUSABLE_METHODS: &str = " names a method that cannot be used (";
const FELL_BACK: &str = "; notified via fallback (";
const NOT_DELIVERED: &str = ", so this page was not delivered.";
const NO_METHOD: &str = " has no verified notification method";

/// For how long nobody is told the same again.
const TOLD_AGAIN_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

/// For how long an email that is on its way keeps others from telling the same person the same:
/// longer than any mail server is waited for. Should the server stop meanwhile, a page after that
/// tells them.
const TOLD_WITHIN: Duration = Duration::from_secs(10 * 60);

/// Whom this server told, for when there is no cache that all servers share, or it does not
/// answer.
static TOLD_HERE: LazyLock<LocalCacheBackend> = LazyLock::new(|| LocalCacheBackend::new(10_000));

/// Why none of a person's rules can send a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum NoRuleSends {
    /// None is for it.
    NoRule,
    /// Each that is goes through one of these channels, and they are off.
    ChannelsOff(Vec<&'static str>),
    /// Each that is names one of these `methods`, and none of them can be used, or goes through
    /// a channel that is `off`.
    Unusable {
        methods: Vec<UnusableMethod>,
        off: Vec<&'static str>,
    },
}

impl NoRuleSends {
    /// Why nothing goes out by rules that go through channels that are `off`, or name `methods`
    /// that cannot be used.
    pub(super) fn why(off: Vec<&'static str>, methods: Vec<UnusableMethod>) -> Self {
        let off = each_once(off);
        if !methods.is_empty() {
            Self::Unusable { methods, off }
        } else if off.is_empty() {
            Self::NoRule
        } else {
            Self::ChannelsOff(off)
        }
    }

    /// The channels that are off.
    fn off(&self) -> &[&'static str] {
        match self {
            Self::NoRule => &[],
            Self::ChannelsOff(off) | Self::Unusable { off, .. } => off,
        }
    }

    /// The channels of the rules' methods.
    fn channels(&self) -> Vec<&'static str> {
        let unusable = match self {
            Self::Unusable { methods, .. } => methods.as_slice(),
            Self::NoRule | Self::ChannelsOff(_) => &[],
        };
        let names = unusable.iter().map(|method| method.channel.name());
        each_once(names.chain(self.off().iter().copied()).collect())
    }
}

fn each_once(mut names: Vec<&'static str>) -> Vec<&'static str> {
    let mut named = HashSet::new();
    names.retain(|name| named.insert(*name));
    names
}

/// Where a page went that none of its person's rules can send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Fallback {
    /// To the methods they verified, on these channels.
    To(Vec<&'static str>),
    /// Nowhere: the project does not fall back on people's methods.
    SwitchedOff,
    /// Nowhere: they verified no method on a channel that is on.
    NoMethod,
}

/// What became of such a page, for the emails that tell of it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Became {
    /// These channels of the methods they verified took it.
    SentOn(Vec<&'static str>),
    /// None of the channels of the methods they verified took it. What the log says of each.
    NotTaken(Vec<(&'static str, String)>),
    /// It went nowhere: the project does not fall back on people's methods.
    SwitchedOff,
    /// It went nowhere: they verified no method on a channel that is on.
    NoMethod,
}

impl Became {
    /// Of a page that went as `fallback` says, whose notifications were `tried`. `None` when
    /// that is not known: another server sends them, or their sends broke off.
    fn of(fallback: &Fallback, tried: Tried) -> Option<Self> {
        match fallback {
            Fallback::SwitchedOff => Some(Self::SwitchedOff),
            Fallback::NoMethod => Some(Self::NoMethod),
            Fallback::To(_) if !tried.taken_by.is_empty() => {
                let channels = tried.taken_by.into_iter().map(DispatchChannel::name);
                Some(Self::SentOn(each_once(channels.collect())))
            }
            Fallback::To(_) => {
                let lines = tried.not_taken.into_iter();
                let lines: Vec<_> = lines
                    .map(|(channel, line)| (channel.name(), line))
                    .collect();
                (!lines.is_empty()).then_some(Self::NotTaken(lines))
            }
        }
    }

    /// Which of the two things people are told of it is, for what remembers it.
    const fn kind(&self) -> &'static str {
        match self {
            Self::SentOn(_) => SENT_ON,
            Self::NotTaken(_) | Self::SwitchedOff | Self::NoMethod => REACHED_NOBODY,
        }
    }

    /// What the log says of each channel that did not take it, for an email.
    fn why_not_taken(&self) -> Vec<SafeHtml> {
        let lines = match self {
            Self::NotTaken(lines) => lines.as_slice(),
            Self::SentOn(_) | Self::SwitchedOff | Self::NoMethod => &[],
        };
        let brand = installation_brand();
        lines
            .iter()
            .map(|(channel, line)| {
                let line = fit(line, LONGEST_LINE);
                SafeHtml::new()
                    .text(channel)
                    .lit(": ")
                    .text(&brand.text(&line))
            })
            .collect()
    }
}

/// The most of a line of the log that an email repeats.
const LONGEST_LINE: usize = 500;

const SENT_ON: &str = "sent-on";
const REACHED_NOBODY: &str = "reached-nobody";

/// A page that none of its person's rules can send, or that they chose not to get.
#[derive(Debug, Clone)]
struct PageWithoutRule {
    why: NoRuleSends,
    project_id: Uuid,
    user_id: Uuid,
    policy_id: Option<Uuid>,
    is_test_page: bool,
    /// What the rule they lack is for: "alert episode".
    noun: &'static str,
    /// What opens "How to Reach Me" on the tab of such rules (`OnCallRuleKind`).
    tab: &'static str,
    severity: String,
}

impl PageWithoutRule {
    /// A `page` of a record of `severity`, which a rule of `rule_type` would be for.
    fn new(
        page: &LoadedPageRow,
        why: NoRuleSends,
        rule_type: Option<&&str>,
        severity: Option<String>,
    ) -> Self {
        let kind = PAGE_RULE_TYPES
            .iter()
            .position(|known| rule_type == Some(known));
        let (noun, tab) = match kind {
            Some(1) => ("incident episode", "?type=incident-episodes"),
            Some(2) => ("alert", "?type=alerts"),
            Some(3) => ("alert episode", "?type=alert-episodes"),
            _ => ("incident", ""),
        };
        Self {
            why,
            project_id: page.project_id,
            user_id: page.user_id,
            policy_id: page.policy_id,
            is_test_page: page.is_test_page,
            noun,
            tab,
            severity: severity
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| "this severity".to_string()),
        }
    }

    /// What the log says of somebody who chose not to be paged
    /// (`getOnCallOptedOutStatusMessage`).
    fn opted_out_message(&self) -> String {
        format!("{OPTED_OUT_START}{} {}s.", self.severity, self.noun)
    }

    /// What the log says became of it. `person` is named where nothing can reach them.
    fn message(&self, fallback: &Fallback, person: Option<&str>) -> String {
        let severity = &self.severity;
        let person = person.unwrap_or("This responder");
        let (goes, to_do) = match &self.why {
            NoRuleSends::ChannelsOff(_) => (CHANNELS_OFF, ""),
            NoRuleSends::Unusable { methods, .. } => (
                UNUSABLE_METHODS,
                if methods.iter().any(UnusableMethod::is_theirs) {
                    " Ask them to verify it, or to register it again, in User Settings > Notification Methods."
                } else {
                    " A server admin can set it right in the Admin Dashboard, under Settings > Notifications > Custom Channels."
                },
            ),
            NoRuleSends::NoRule => {
                return match fallback {
                    Fallback::To(channels) => format!(
                        "{NO_RULE_START}{severity}{FELL_BACK}{}).",
                        channels.join(", ")
                    ),
                    Fallback::SwitchedOff => NO_RULES_MESSAGE.to_string(),
                    Fallback::NoMethod => format!(
                        "{person}{NO_METHOD}, so this page could not be delivered. Ask them to add one in User Settings > Notification Methods."
                    ),
                };
            }
        };
        let became = match fallback {
            Fallback::To(channels) => format!("{FELL_BACK}{}).", channels.join(", ")),
            Fallback::SwitchedOff => format!(", and this project does not fall back on people's verified methods{NOT_DELIVERED}"),
            Fallback::NoMethod => format!(", and {person}{NO_METHOD} on a channel that is on, so this page could not be delivered."),
        };
        let channels = self.why.channels().join(", ");
        format!("{EVERY_RULE_START}{severity}{goes}{channels}){became}{to_do}")
    }

    /// What is wrong with the methods that their rules name and who sets it right, for an email
    /// to `reader`.
    fn what_to_set_right(&self, reader: Reader) -> Vec<SafeHtml> {
        let unusable = match &self.why {
            NoRuleSends::Unusable { methods, .. } => methods.as_slice(),
            NoRuleSends::NoRule | NoRuleSends::ChannelsOff(_) => &[],
        };
        let of_methods = unusable.iter().map(|method| method.sentence(reader));
        let of_channels = who_turns_on(self.why.off());
        let of_channels = of_channels
            .iter()
            .map(|sentence| SafeHtml::new().text(sentence).lit("."));
        of_methods.chain(of_channels).collect()
    }

    /// Logs that `whom` could not be told of it.
    fn not_told(&self, whom: &str, error: &sqlx::Error) {
        tracing::error!(
            project_id = %self.project_id,
            user_id = %self.user_id,
            whom,
            %error,
            "Could not tell that somebody was paged without a notification rule"
        );
    }

    /// What remembers that somebody was told what `became` of such a page.
    fn told_key(&self, became: &str, (role, reader): (&str, Uuid)) -> String {
        let why = match self.why {
            NoRuleSends::NoRule => "without-rule",
            NoRuleSends::ChannelsOff(_) => "channels-off",
            NoRuleSends::Unusable { .. } => "unusable-methods",
        };
        format!(
            "on-call-page-{why}:{became}:{role}:{reader}:{}:{}:{}",
            self.project_id, self.user_id, self.noun
        )
    }
}

/// Why a page did not go out by a rule of its person, as its line says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WithoutRule {
    /// They chose not to be paged for records like it.
    OptedOut,
    /// They have no rule for it.
    NoRule(WentTo),
    /// Their rules for it all go through these channels, which are off.
    ChannelsOff(Vec<OnCallPageChannel>, WentTo),
    /// One of their rules for it names a method that cannot be used, and none can send it. These
    /// are the channels of the rules.
    UnusableMethods(Vec<OnCallPageChannel>, WentTo),
}

/// Where such a page went instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WentTo {
    /// To the methods they verified.
    TheirMethods,
    /// Nowhere: the project does not fall back on people's methods.
    NowhereAsSwitchedOff,
    /// Nowhere: they verified no method that it could use.
    NowhereAsNoMethod,
}

impl WentTo {
    /// What the end of a line says, after its severity or its channels.
    fn read(became: &str) -> Option<Self> {
        if became.starts_with(FELL_BACK) {
            Some(Self::TheirMethods)
        } else if became.contains(NOT_DELIVERED) {
            Some(Self::NowhereAsSwitchedOff)
        } else {
            became
                .contains(NO_METHOD)
                .then_some(Self::NowhereAsNoMethod)
        }
    }
}

impl WithoutRule {
    /// What `line` says, when it is one that [`PageWithoutRule`] writes.
    pub(crate) fn read(line: &str) -> Option<Self> {
        if line.starts_with(OPTED_OUT_START) {
            return Some(Self::OptedOut);
        }
        if line == NO_RULES_MESSAGE {
            return Some(Self::NoRule(WentTo::NowhereAsSwitchedOff));
        }
        let of_rules = [CHANNELS_OFF, UNUSABLE_METHODS]
            .into_iter()
            .filter_map(|why| Some((why, line.rsplit_once(why)?.1)))
            .find(|_| line.starts_with(EVERY_RULE_START));
        if let Some((why, said)) = of_rules {
            let (channels, became) = said.split_once(')')?;
            let channels = channels
                .split(", ")
                .filter_map(OnCallPageChannel::from_value)
                .collect();
            let went_to = WentTo::read(became)?;
            return Some(if why == CHANNELS_OFF {
                Self::ChannelsOff(channels, went_to)
            } else {
                Self::UnusableMethods(channels, went_to)
            });
        }
        if line.starts_with(NO_RULE_START) && line.contains(FELL_BACK) {
            return Some(Self::NoRule(WentTo::TheirMethods));
        }
        line.contains(NO_METHOD)
            .then_some(Self::NoRule(WentTo::NowhereAsNoMethod))
    }
}

impl DispatchChannel {
    /// Its name, where a sentence lists channels.
    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Email => "Email",
            Self::Sms => "SMS",
            Self::Call => "Call",
            Self::Push => "Push",
            Self::WhatsApp => "WhatsApp",
            Self::Telegram => "Telegram",
            Self::Slack => "Slack",
            Self::MicrosoftTeams => "Microsoft Teams",
            Self::Mattermost => "Mattermost",
            Self::Webhook => "Webhook",
            Self::CustomChannel => "Custom Channel",
        }
    }
}

/// An email, before it is addressed.
struct Letter {
    subject: String,
    message: SafeHtml,
}

/// Whoever was paged, and where, for the emails.
struct Paged {
    project: String,
    name: Option<String>,
    email: String,
}

/// "Push, Email and Slack".
fn list(channels: &[&str]) -> String {
    match channels {
        [] => String::new(),
        [only] => (*only).to_string(),
        [others @ .., last] => format!("{} and {last}", others.join(", ")),
    }
}

/// What somebody has none of whose rules for a page can send it.
fn rules_that_send_nothing(why: &NoRuleSends) -> String {
    let channels = why.channels();
    let are = match (why, channels.as_slice()) {
        (NoRuleSends::NoRule, _) => return "no notification rule for it".to_string(),
        (NoRuleSends::ChannelsOff(_), [_]) => "on a channel that is switched off",
        (NoRuleSends::ChannelsOff(_), _) => "on channels that are switched off",
        (NoRuleSends::Unusable { .. }, [_]) => "with a method that cannot be used",
        (NoRuleSends::Unusable { .. }, _) => "with methods that cannot be used",
    };
    format!("notification rules for it only {are} ({})", list(&channels))
}

/// The names in it are people's, so each is escaped: the template shows a message as it is.
fn letter_to_owners(
    page: &PageWithoutRule,
    became: &Became,
    paged: &Paged,
    policy: Option<(String, String)>,
) -> Letter {
    let noun = page.noun;
    let person = match &paged.name {
        Some(name) => format!("{name} ({})", paged.email),
        None => paged.email.clone(),
    };
    let rules = rules_that_send_nothing(&page.why);
    let on_a_channel = ", and no verified notification method on a channel that is on";
    let (no_method, to_do) = match &page.why {
        NoRuleSends::NoRule => (
            " and no verified notification method to fall back on",
            format!("Ask them to add a rule for {} {noun} in", page.severity),
        ),
        NoRuleSends::ChannelsOff(_) => (
            on_a_channel,
            format!("Switch that on again, or ask them to add a rule for {} {noun} on another channel in", page.severity),
        ),
        NoRuleSends::Unusable { .. } => (
            on_a_channel,
            format!("Have that set right, or ask them to add a rule for {} {noun} with another method in", page.severity),
        ),
    };
    let nowhere = "so this page reached them on no channel at all. If they are the only responder on this escalation level, it reached nobody.";
    let reached_nobody = |how: String| {
        (
            format!("A page in {} reached nobody", paged.project),
            " and the page could not be delivered".to_string(),
            how,
        )
    };
    let (subject, went_out, how) = match became {
        Became::SentOn(channels) => (
            format!("On-call fallback used in {}", paged.project),
            match page.why {
                NoRuleSends::NoRule => ", but has no notification rule configured for it".to_string(),
                NoRuleSends::ChannelsOff(_) | NoRuleSends::Unusable { .. } => {
                    format!(", but has {rules}")
                }
            },
            format!(
                "The page was delivered on their verified {} as a fallback, so nobody was dropped this time.",
                list(channels)
            ),
        ),
        Became::NotTaken(_) => reached_nobody(format!("They have {rules}. We tried the methods they verified instead, and none of them took it so far, {nowhere}")),
        Became::SwitchedOff => reached_nobody(format!("They have {rules}, and the project has the fallback on people's verified methods switched off, {nowhere}")),
        Became::NoMethod => reached_nobody(format!("They have {rules}{no_method}, {nowhere}")),
    };
    let mut lines = vec![
        SafeHtml::new()
            .text(&person)
            .lit(" was paged for a ")
            .text(&page.severity)
            .lit(" ")
            .lit(noun)
            .lit(" in ")
            .text(&paged.project)
            .text(&went_out)
            .lit("."),
        SafeHtml::new().text(&how),
    ];
    lines.extend(became.why_not_taken());
    lines.extend(page.what_to_set_right(Reader::AnOwner));
    if let Some((name, link)) = policy {
        lines.push(SafeHtml::new().lit("On-call policy: ").link(&link, &name));
    }
    lines.push(
        SafeHtml::new()
            .text(&to_do)
            .lit(" User Settings &gt; How to Reach Me, or remove them from the escalation level if they are not meant to be paged for it."),
    );
    Letter {
        subject,
        message: SafeHtml::join(&lines, "<br/><br/>"),
    }
}

fn letter_to_person(
    page: &PageWithoutRule,
    became: &Became,
    project: &str,
    rules_link: &str,
) -> Letter {
    let paged = format!(
        "You were paged for a {} {} in {project}",
        page.severity, page.noun
    );
    let could_not_reach_you = format!("A page in {project} could not reach you");
    let safety_net = "That fallback is a safety net, not a setting: it ignores everything you may have configured about how and when you want to be reached.";
    let is_off = matches!(page.why, NoRuleSends::ChannelsOff(_));
    let (subject, mut lines, to_do) = match (&page.why, became) {
        (why, Became::NotTaken(_)) => (
            could_not_reach_you,
            vec![SafeHtml::new().text(&format!("{paged} and we could not deliver it. You have {}. We tried the methods you verified instead, and none of them took it so far.", rules_that_send_nothing(why)))],
            "Until that is set right, or you add another verified notification method, every page like it that is routed to you can be lost",
        ),
        (NoRuleSends::NoRule, Became::SentOn(channels)) => (
            format!("You were paged in {project} without a notification rule"),
            vec![
                SafeHtml::new().text(&format!("{paged}, but you have no notification rule configured for it. We reached you on your verified {} instead.", list(channels))),
                SafeHtml::new().text(safety_net),
            ],
            "Set up a rule so future pages arrive the way you want them to",
        ),
        (NoRuleSends::NoRule, Became::SwitchedOff) => (
            could_not_reach_you,
            vec![SafeHtml::new().text(&format!("{paged} and we could not deliver it. You have no notification rule for it, and the project has the fallback on people's verified methods switched off, so nothing was sent anywhere."))],
            "Until you add a rule, every page like it that is routed to you is lost",
        ),
        (NoRuleSends::NoRule, Became::NoMethod) => (
            could_not_reach_you,
            vec![SafeHtml::new().text(&format!("{paged} and we could not deliver it. You have no notification rule for it and no verified notification method to fall back on, so nothing was sent anywhere."))],
            "Until you add a verified notification method and a rule, every page routed to you is lost",
        ),
        (why, Became::SentOn(channels)) => (
            format!(
                "You were paged in {project} on another {} than your rules name",
                if is_off { "channel" } else { "method" }
            ),
            vec![
                SafeHtml::new().text(&format!("{paged}, but you have {}. We reached you on your verified {} instead.", rules_that_send_nothing(why), list(channels))),
                SafeHtml::new().text(safety_net),
            ],
            if is_off {
                "Add a rule on another channel so future pages arrive the way you want them to"
            } else {
                "Set that right, or add a rule with another method, so future pages arrive the way you want them to"
            },
        ),
        (why, Became::SwitchedOff) => (
            could_not_reach_you,
            vec![SafeHtml::new().text(&format!("{paged} and we could not deliver it. You have {}, and the project has the fallback on people's verified methods switched off, so nothing was sent anywhere.", rules_that_send_nothing(why)))],
            if is_off {
                "Until you add a rule on another channel, every page like it that is routed to you is lost"
            } else {
                "Until that is set right, or you add a rule with another method, every page like it that is routed to you is lost"
            },
        ),
        (why, Became::NoMethod) => (
            could_not_reach_you,
            vec![SafeHtml::new().text(&format!("{paged} and we could not deliver it. You have {}, and no verified notification method on a channel that is on, so nothing was sent anywhere.", rules_that_send_nothing(why)))],
            if is_off {
                "Until you add a verified notification method on another channel, every page like it that is routed to you is lost"
            } else {
                "Until that is set right, or you add another verified notification method, every page like it that is routed to you is lost"
            },
        ),
    };
    lines.extend(became.why_not_taken());
    lines.extend(page.what_to_set_right(Reader::Themselves));
    lines.push(
        SafeHtml::new()
            .lit(to_do)
            .lit(": ")
            .link(rules_link, rules_link),
    );
    Letter {
        subject,
        message: SafeHtml::join(&lines, "<br/><br/>"),
    }
}

/// Keeps in `told` for a day that somebody was told what `key` names, or that they were not.
async fn remember(told: &dyn CacheBackend, key: &str, is_told: bool) {
    let kept = if is_told {
        told.set(key, "told".to_string(), TOLD_AGAIN_AFTER).await
    } else {
        told.delete(key).await
    };
    if let Err(error) = kept {
        tracing::warn!(%error, "Could not note whether somebody was told of a page without a notification rule");
    }
}

impl LiveNotificationDispatcher {
    /// Ends `page`, whose person chose not to get it, and says so in the log.
    pub(super) async fn note_opt_out(
        &self,
        page: &LoadedPageRow,
        scope: &RuleScope,
    ) -> Result<(), sqlx::Error> {
        let page_without_rule = self.without_rule(page, scope, NoRuleSends::NoRule).await;
        let message = page_without_rule.opted_out_message();
        self.note_page(
            page,
            UserOnCallPageStatus::Completed,
            &message,
            (STEP_SKIPPED, &message),
        )
        .await
    }

    /// Says in the log where `page` went, which none of its person's rules can send, or that
    /// messages of it are `held`, and tells those who can change that what became of it, once its
    /// notifications were tried.
    pub(super) async fn note_fallback(
        &self,
        page: &LoadedPageRow,
        scope: &RuleScope,
        why: NoRuleSends,
        (fallback, held): (Fallback, Option<&str>),
        first_tries: FirstTries,
    ) -> Result<(), sqlx::Error> {
        let without_rule = self.without_rule(page, scope, why).await;
        let (status, line_status) = match fallback {
            Fallback::To(_) => (UserOnCallPageStatus::Completed, STEP_NOTIFICATION_SENT),
            Fallback::SwitchedOff | Fallback::NoMethod => (UserOnCallPageStatus::Error, STEP_ERROR),
        };
        let person = match fallback {
            Fallback::NoMethod => self.person_named(page.user_id).await,
            Fallback::To(_) | Fallback::SwitchedOff => None,
        };
        let message = match held {
            Some(line) => line.to_string(),
            None => without_rule.message(&fallback, person.as_deref()),
        };
        let message = fit(&message, 500);
        let noted = self
            .note_page(page, status, &message, (line_status, &message))
            .await;
        if noted.is_ok() || matches!(fallback, Fallback::To(_)) {
            self.tell_of_missing_rule(without_rule, fallback, first_tries);
        }
        noted
    }

    /// What the log and the emails say of `page`. A severity whose name cannot be read is "this
    /// severity": no page waits for it.
    async fn without_rule(
        &self,
        page: &LoadedPageRow,
        (rule_types, is_incident_severity, severity_id): &RuleScope,
        why: NoRuleSends,
    ) -> PageWithoutRule {
        let sql = if *is_incident_severity {
            r#"SELECT "name" FROM "IncidentSeverity" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        } else {
            r#"SELECT "name" FROM "AlertSeverity" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        };
        let severity = sqlx::query_scalar::<_, Option<String>>(sql)
            .bind(severity_id)
            .fetch_optional(&self.pool)
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(user_on_call_log_id = %page.user_on_call_log_id, %error, "Could not read the severity of a page for what the log says of it");
                None
            });
        PageWithoutRule::new(page, why, rule_types.first(), severity.flatten())
    }

    /// The person's name, or their address when they have none.
    async fn person_named(&self, user_id: Uuid) -> Option<String> {
        sqlx::query_scalar::<_, Option<String>>(
            r#"SELECT COALESCE(NULLIF(btrim("name"), ''), NULLIF(btrim("email"), ''))
               FROM "User" WHERE "_id" = $1"#,
        )
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(%user_id, %error, "Could not read who a page could not reach for what the log says of it");
            None
        })
        .flatten()
    }

    /// Tells the owners of the page's policy, or the project's when it has none, and the person
    /// what became of `page`, behind it and once each of its notifications was tried. For each
    /// kind of record, each of them is told once in a day of a page that was sent on, and once of
    /// one that reached nobody, also when they read before that the pages arrive. Nobody is told
    /// of a test: whoever sent that reads its result.
    fn tell_of_missing_rule(
        &self,
        page: PageWithoutRule,
        fallback: Fallback,
        first_tries: FirstTries,
    ) {
        let Some(mail) = self.mail_service.clone().filter(|_| !page.is_test_page) else {
            return;
        };
        let dispatcher = self.clone();
        // A provider may answer after minutes: that long no place at the database is held.
        on_their_way::start(async move {
            let tried = first_tries.ended().await;
            if let Some(became) = Became::of(&fallback, tried) {
                on_their_way::after_pages(async move {
                    dispatcher.tell_what_became(&mail, &page, &became).await;
                });
            }
        });
    }

    async fn tell_what_became(&self, mail: &MailService, page: &PageWithoutRule, became: &Became) {
        let paged = match self.paged(page).await {
            Ok(Some(paged)) => paged,
            Ok(None) => return,
            Err(error) => return page.not_told("anybody", &error),
        };
        let (owners, ()) = tokio::join!(
            self.tell_owners(mail, page, became, &paged),
            self.tell_person(mail, page, became, &paged)
        );
        if let Err(error) = owners {
            page.not_told("the owners", &error);
        }
    }

    async fn tell_owners(
        &self,
        mail: &MailService,
        page: &PageWithoutRule,
        became: &Became,
        paged: &Paged,
    ) -> Result<(), sqlx::Error> {
        let owners = self.owners(page.project_id, page.policy_id).await?;
        if owners.is_empty() {
            let key = page.told_key(became.kind(), ("log", page.project_id));
            if let Some(told) = self.claim(&key).await {
                tracing::error!(
                    project_id = %page.project_id,
                    user_id = %page.user_id,
                    "Neither the on-call policy nor the project has an owner to tell that somebody was paged without a notification rule"
                );
                remember(told, &key, true).await;
            }
            return Ok(());
        }
        let policy = self.policy(page).await?;
        let letter = letter_to_owners(page, became, paged, policy);
        for (owner, email) in owners {
            self.tell(mail, (page, became), ("owner", owner), email, &letter)
                .await;
        }
        Ok(())
    }

    async fn tell_person(
        &self,
        mail: &MailService,
        page: &PageWithoutRule,
        became: &Became,
        paged: &Paged,
    ) {
        if paged.email.is_empty() {
            return;
        }
        let rules = format!("user-settings/on-call-rules{}", page.tab);
        let letter = letter_to_person(
            page,
            became,
            &paged.project,
            &self.dashboard_link(page, &rules),
        );
        let (person, email) = (("person", page.user_id), paged.email.clone());
        self.tell(mail, (page, became), person, email, &letter)
            .await;
    }

    /// Emails `letter` to `reader`, who has `email`, unless they were told the same in the last
    /// day. One that could not be sent told them nothing: the next page tries again.
    async fn tell(
        &self,
        mail: &MailService,
        (page, became): (&PageWithoutRule, &Became),
        reader: (&str, Uuid),
        email: String,
        letter: &Letter,
    ) {
        let key = page.told_key(became.kind(), reader);
        let Some(told) = self.claim(&key).await else {
            return;
        };
        let is_sent = self.post(mail, page, reader.1, email, letter).await;
        remember(told, &key, is_sent).await;
        if is_sent && matches!(became, Became::SentOn(_)) {
            // They read now that the pages arrive, so the next one that does not is news.
            remember(told, &page.told_key(REACHED_NOBODY, reader), false).await;
        }
    }

    fn dashboard_link(&self, page: &PageWithoutRule, path: &str) -> String {
        format!(
            "{}/dashboard/{}/{path}",
            self.public_base_url.trim().trim_end_matches('/'),
            page.project_id
        )
    }

    /// Whoever was paged, and where. `None` once the project or they are gone.
    async fn paged(&self, page: &PageWithoutRule) -> Result<Option<Paged>, sqlx::Error> {
        let paged: Option<(String, Option<String>, String)> = sqlx::query_as(
            r#"SELECT COALESCE(NULLIF(btrim(project."name"), ''), 'your project'),
                      NULLIF(btrim(person."name"), ''), btrim(person."email")
               FROM "Project" project, "User" person
               WHERE project."_id" = $1 AND project."deletedAt" IS NULL
                 AND person."_id" = $2 AND person."deletedAt" IS NULL"#,
        )
        .bind(page.project_id)
        .bind(page.user_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(paged.map(|(project, name, email)| Paged {
            project,
            name,
            email,
        }))
    }

    /// The name of the page's policy, and where the Dashboard shows it.
    async fn policy(
        &self,
        page: &PageWithoutRule,
    ) -> Result<Option<(String, String)>, sqlx::Error> {
        let Some(policy_id) = page.policy_id else {
            return Ok(None);
        };
        let name: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT NULLIF(btrim("name"), '') FROM "OnCallDutyPolicy"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(policy_id)
        .fetch_optional(&self.pool)
        .await?;
        let link = self.dashboard_link(page, &format!("on-call-duty/policies/{policy_id}"));
        Ok(name.map(|name| (name.unwrap_or_else(|| "View policy".to_string()), link)))
    }

    /// The owners of the policy, or the project's when it has none: members of the project, and
    /// of an owner team those who joined it.
    async fn owners(
        &self,
        project_id: Uuid,
        policy_id: Option<Uuid>,
    ) -> Result<Vec<(Uuid, String)>, sqlx::Error> {
        let of_policy: Vec<(Uuid, String)> = sqlx::query_as(
            r#"SELECT DISTINCT person."_id", person."email"
               FROM "TeamMember" member
               JOIN "User" person ON person."_id" = member."userId"
                   AND person."deletedAt" IS NULL AND btrim(person."email") <> ''
               WHERE member."projectId" = $1 AND member."hasAcceptedInvitation" = TRUE
                 AND member."deletedAt" IS NULL
                 AND (EXISTS (SELECT 1 FROM "OnCallDutyPolicyOwnerUser" owner
                              WHERE owner."onCallDutyPolicyId" = $2
                                AND owner."userId" = member."userId"
                                AND owner."deletedAt" IS NULL)
                      OR EXISTS (SELECT 1 FROM "OnCallDutyPolicyOwnerTeam" owner
                                 WHERE owner."onCallDutyPolicyId" = $2
                                   AND owner."teamId" = member."teamId"
                                   AND owner."deletedAt" IS NULL))
               ORDER BY person."email""#,
        )
        .bind(project_id)
        .bind(policy_id)
        .fetch_all(&self.pool)
        .await?;
        if !of_policy.is_empty() {
            return Ok(of_policy);
        }
        sqlx::query_as(
            r#"SELECT DISTINCT person."_id", person."email"
               FROM "TeamPermission" permission
               JOIN "TeamMember" member ON member."teamId" = permission."teamId"
                   AND member."projectId" = permission."projectId"
                   AND member."hasAcceptedInvitation" = TRUE AND member."deletedAt" IS NULL
               JOIN "User" person ON person."_id" = member."userId"
                   AND person."deletedAt" IS NULL AND btrim(person."email") <> ''
               WHERE permission."projectId" = $1 AND permission."permission" = 'ProjectOwner'
                 AND COALESCE(permission."isBlockPermission", FALSE) = FALSE
                 AND permission."deletedAt" IS NULL
               ORDER BY person."email""#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Where to [`remember`] that somebody is told what `key` names. `None` when they were in the
    /// last day, or are being told, on any server.
    async fn claim(&self, key: &str) -> Option<&dyn CacheBackend> {
        let being_told = || "being told".to_string();
        let shared = self.cache.as_deref().and_then(|cache| cache.as_valkey());
        if let Some(valkey) = shared {
            match valkey.set_if_absent(key, being_told(), TOLD_WITHIN).await {
                Ok(is_first) => return is_first.then_some(valkey as &dyn CacheBackend),
                Err(error) => {
                    tracing::warn!(%error, "Could not read whether people were told of a page without a notification rule today");
                }
            }
        }
        let here: &LocalCacheBackend = &TOLD_HERE;
        let is_first = here.set_if_absent(key, being_told(), TOLD_WITHIN).await;
        is_first
            .unwrap_or(true)
            .then_some(here as &dyn CacheBackend)
    }

    /// Sends `letter`, and says whether it went out. Somebody it does not reach keeps nobody else
    /// from getting theirs.
    async fn post(
        &self,
        mail: &MailService,
        page: &PageWithoutRule,
        user_id: Uuid,
        email: String,
        letter: &Letter,
    ) -> bool {
        let outgoing = OutgoingEmail {
            to_email: email,
            envelope: EmailEnvelope::simple_message(&letter.subject, &letter.message),
            ..OutgoingEmail::default()
        };
        let options = EmailSendOptions {
            project_id: Some(page.project_id.to_string()),
            about: EmailAbout {
                user_id: Some(user_id.to_string()),
                ..EmailAbout::default()
            },
            ..EmailSendOptions::default()
        };
        let sent = mail.send(&outgoing, &options).await;
        if let Err(error) = &sent {
            tracing::error!(
                project_id = %page.project_id,
                %user_id,
                %error,
                "Could not email somebody that a page had no notification rule"
            );
        }
        sent.is_ok()
    }
}

/// What the log says of somebody who opted out of pages about alert episodes of "Critical", and
/// what it says became of a page about one that none of its person's rules can send: a line for
/// each case, for the test of what the Dashboard reads (`escalation/log_lines_tests.rs`).
#[cfg(test)]
pub(crate) fn lines_without_rule() -> (String, Vec<String>) {
    let unusable = |channel| UnusableMethod {
        channel,
        method_id: Uuid::nil(),
        why: super::unusable::Why::NotVerified,
        name: String::new(),
    };
    let page = |why: NoRuleSends| PageWithoutRule {
        why,
        project_id: Uuid::nil(),
        user_id: Uuid::nil(),
        policy_id: None,
        is_test_page: false,
        noun: "alert episode",
        tab: "",
        severity: "Critical".to_string(),
    };
    let lines = [
        NoRuleSends::NoRule,
        NoRuleSends::ChannelsOff(vec!["SMS", "Push"]),
        NoRuleSends::Unusable {
            methods: vec![unusable(DispatchChannel::Push)],
            off: vec!["SMS"],
        },
        NoRuleSends::Unusable {
            methods: vec![unusable(DispatchChannel::CustomChannel)],
            off: Vec::new(),
        },
    ]
    .into_iter()
    .map(page)
    .flat_map(|page| {
        [
            page.message(&Fallback::To(vec!["Email", "WhatsApp"]), None),
            page.message(&Fallback::SwitchedOff, None),
            page.message(&Fallback::NoMethod, None),
            page.message(&Fallback::NoMethod, Some("Ada Lovelace")),
        ]
    })
    .collect();
    (page(NoRuleSends::NoRule).opted_out_message(), lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_became_what_its_channels_answered() {
        let (email, slack) = (DispatchChannel::Email, DispatchChannel::Slack);
        let refused = |channel| (channel, "refused".to_string());
        let said = |channel| (channel, "refused".to_string());
        let sent = || Fallback::To(vec!["Email", "Slack"]);
        for (fallback, taken_by, not_taken, became) in [
            (
                sent(),
                vec![email, slack, email],
                vec![],
                Some(Became::SentOn(vec!["Email", "Slack"])),
            ),
            (
                sent(),
                vec![slack],
                vec![refused(email)],
                Some(Became::SentOn(vec!["Slack"])),
            ),
            (
                sent(),
                vec![],
                vec![refused(email), refused(slack)],
                Some(Became::NotTaken(vec![said("Email"), said("Slack")])),
            ),
            // Another server sends them, or their sends broke off.
            (sent(), vec![], vec![], None),
            (
                Fallback::SwitchedOff,
                vec![],
                vec![],
                Some(Became::SwitchedOff),
            ),
            (Fallback::NoMethod, vec![], vec![], Some(Became::NoMethod)),
        ] {
            let tried = Tried {
                taken_by,
                not_taken,
            };
            assert_eq!(Became::of(&fallback, tried), became, "{fallback:?}");
        }
    }
}
