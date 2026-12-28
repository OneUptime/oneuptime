//! The answer of "Who was told", from the rows that its reader may read (`buildWhoWasTold`):
//! each person with their pages and notifications, each channel with its notifications, and each
//! target that reached nobody, in order of time.

use super::log_status::{Delivery, LogKind, StatusLine};
use super::read::{Log, Run, Step, Subscribers, Why};
use crate::paging_feed::channels::OnCallPageChannel;
use crate::paging_feed::text::{STEP_ACKNOWLEDGED, STEP_ERROR, STEP_SKIPPED};
use ou_notifications::workspace_channel_links::is_slack_id;
use serde::Serialize;
use std::collections::HashMap;

/// What the server answers (`WhoWasToldResult`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Answer<'a> {
    pub(super) record_kind: &'static str,
    pub(super) record_id: &'a str,
    pub(super) checked_at: String,
    #[serde(flatten)]
    pub(super) told: Told,
    pub(super) runs: Vec<Run>,
    /// An incident's; an alert is never public.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) subscribers: Option<Subscribers>,
    pub(super) hidden_notification_count: u64,
    pub(super) hidden_run_count: u64,
    pub(super) is_truncated: bool,
}

/// Who was told, and who was not.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Told {
    pub(super) people: Vec<Person>,
    pub(super) channels: Vec<Channel>,
    pub(super) not_paged: Vec<Target>,
}

/// Somebody who was paged or told, or whose page was skipped.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Person {
    pub(super) user_id: String,
    /// Empty where the reader may read nothing that names them.
    pub(super) name: String,
    pub(super) status: Standing,
    pub(super) first_at: String,
    pub(super) last_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) acknowledged_at: Option<String>,
    pub(super) pages: Vec<Page>,
    pub(super) notifications: Vec<Notification>,
    pub(super) failed_count: usize,
}

/// A channel of a workspace, a webhook or an address that no person's notification went to.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Channel {
    pub(super) key: String,
    pub(super) channel: &'static str,
    pub(super) name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) workspace_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) message_url: Option<String>,
    pub(super) status: Standing,
    pub(super) first_at: String,
    pub(super) last_at: String,
    pub(super) notifications: Vec<Notification>,
    pub(super) failed_count: usize,
}

/// Where a person or a channel stands (`WhoWasToldStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(super) enum Standing {
    /// They acknowledged a page.
    Acknowledged,
    /// Something reached them.
    Told,
    /// Nothing has yet, and something is on its way.
    Sending,
    /// Nothing went out, and something failed.
    Failed,
    /// They were not paged on purpose.
    Skipped,
}

/// What became of a step (`OnCallTestPageStepStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(super) enum Outcome {
    Paged,
    Acknowledged,
    Skipped,
    Failed,
}

/// One page of a person's.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Page {
    id: String,
    run_id: String,
    policy_name: String,
    is_direct_page: bool,
    pub(super) status: Outcome,
    status_message: String,
    pub(super) channels: Vec<&'static str>,
    paged_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    acknowledged_at: Option<String>,
    #[serde(flatten)]
    why: Why,
    #[serde(skip_serializing_if = "Option::is_none")]
    covering_for_name: Option<String>,
    /// Whether it is on its way, with nothing out by it yet.
    #[serde(skip)]
    pub(super) is_under_way: bool,
}

/// A target of a level that reached nobody.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Target {
    id: String,
    run_id: String,
    policy_name: String,
    is_direct_page: bool,
    status_message: String,
    at: String,
    #[serde(flatten)]
    why: Why,
}

/// One notification, as its log has it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Notification {
    pub(super) id: String,
    kind: LogKind,
    channel: &'static str,
    pub(super) status: Delivery,
    pub(super) log_status: LogStatus,
    /// Why it did not go out, or how the call ended. What the log says of one that went out
    /// names its provider's id, and stays in the log.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) status_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace_type: Option<String>,
    sent_at: String,
    is_on_call_page: bool,
}

/// The status in the log's own words, which the Dashboard draws as the log does.
#[derive(Debug, Serialize)]
pub(super) struct LogStatus {
    kind: LogKind,
    status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) line: Option<StatusLine>,
}

impl Told {
    /// Puts together what `steps` of `runs` and `logs` say. All three are in order of time.
    pub(super) fn of(runs: &[Run], steps: Vec<Step>, logs: Vec<Log>) -> Self {
        let runs: HashMap<&str, &Run> = runs.iter().map(|run| (run.id.as_str(), run)).collect();
        let mut people: HashMap<String, Person> = HashMap::new();
        let mut channels: HashMap<String, Channel> = HashMap::new();
        let mut not_paged = Vec::new();
        for mut step in steps {
            let run = runs.get(step.run_id.as_str()).copied();
            match step.user_id.take() {
                Some(user_id) => {
                    let person = Person::among(&mut people, &user_id, step.user_name.take());
                    person.pages.push(Page::of(step, run));
                }
                None => not_paged.push(Target::of(step, run)),
            }
        }
        for mut log in logs {
            let notifications = match log.user_id.take() {
                Some(user_id) => {
                    let person = Person::among(&mut people, &user_id, log.user_name.take());
                    &mut person.notifications
                }
                None => &mut Channel::among(&mut channels, &log).notifications,
            };
            notifications.push(Notification::of(log));
        }
        let mut people: Vec<Person> = people.into_values().map(Person::summed_up).collect();
        // Two of the same moment by a text, so that they keep their places from read to read.
        people.sort_by(|a, b| {
            (&a.first_at, &a.name, &a.user_id).cmp(&(&b.first_at, &b.name, &b.user_id))
        });
        let mut channels: Vec<Channel> = channels.into_values().map(Channel::summed_up).collect();
        channels
            .sort_by(|a, b| (&a.first_at, &a.name, &a.key).cmp(&(&b.first_at, &b.name, &b.key)));
        Self {
            people,
            channels,
            not_paged,
        }
    }
}

impl Person {
    /// The person of `user_id` among `people`, by the first `name` anything says.
    fn among<'a>(
        people: &'a mut HashMap<String, Self>,
        user_id: &str,
        name: Option<String>,
    ) -> &'a mut Self {
        let user_id = user_id.to_lowercase();
        let person = people.entry(user_id.clone()).or_insert_with(|| Self {
            user_id,
            name: String::new(),
            status: Standing::Sending,
            first_at: String::new(),
            last_at: String::new(),
            acknowledged_at: None,
            pages: Vec::new(),
            notifications: Vec::new(),
            failed_count: 0,
        });
        if person.name.is_empty() {
            person.name = name.unwrap_or_default();
        }
        person
    }

    /// Where they stand, once all their pages and notifications are there.
    fn summed_up(mut self) -> Self {
        self.notifications.sort_by(|a, b| a.sent_at.cmp(&b.sent_at));
        self.status = Standing::of(&self.pages, &self.notifications);
        (self.first_at, self.last_at) = first_and_last(&self.pages, &self.notifications);
        let acknowledged = self
            .pages
            .iter()
            .filter_map(|page| page.acknowledged_at.as_ref());
        self.acknowledged_at = acknowledged.min().cloned();
        self.failed_count = count_failed(&self.notifications);
        self
    }
}

/// Slack records the posted message's timestamp as the thread id.
fn slack_message_url(log: &Log) -> Option<String> {
    if log.workspace_type.as_deref() != Some("Slack") || log.status != "Success" {
        return None;
    }
    let channel = log.channel_id.as_deref()?;
    let (seconds, micros) = log.thread_id.as_deref()?.split_once('.')?;
    (channel.starts_with(['C', 'G'])
        && is_slack_id(channel)
        && seconds.len() == 10
        && micros.len() == 6
        && seconds
            .bytes()
            .chain(micros.bytes())
            .all(|b| b.is_ascii_digit()))
    .then(|| format!("https://slack.com/archives/{channel}/p{seconds}{micros}"))
}

impl Channel {
    /// The channel among `channels` that `log` went to.
    fn among<'a>(channels: &'a mut HashMap<String, Self>, log: &Log) -> &'a mut Self {
        let channel = channel_of(log);
        let (id, name) = match log.kind {
            LogKind::Workspace => (
                log.channel_id.as_ref().or(log.channel_name.as_ref()),
                log.channel_name.as_ref().or(log.channel_id.as_ref()),
            ),
            _ => (log.address.as_ref(), log.address.as_ref()),
        };
        let id = id.map(|id| id.to_lowercase()).unwrap_or_default();
        let key = format!("{channel}|{id}");
        let group = channels.entry(key.clone()).or_insert_with(|| Self {
            key,
            channel,
            name: name.cloned().unwrap_or_default(),
            workspace_type: log.workspace_type.clone(),
            message_url: None,
            status: Standing::Sending,
            first_at: String::new(),
            last_at: String::new(),
            notifications: Vec::new(),
            failed_count: 0,
        });
        // Logs arrive oldest first. Keep the original post when later updates arrive.
        if group.message_url.is_none() {
            group.message_url = slack_message_url(log);
        }
        group
    }

    /// Where it stands, once all its notifications are there.
    fn summed_up(mut self) -> Self {
        self.notifications.sort_by(|a, b| a.sent_at.cmp(&b.sent_at));
        self.status = Standing::of(&[], &self.notifications);
        (self.first_at, self.last_at) = first_and_last(&[], &self.notifications);
        self.failed_count = count_failed(&self.notifications);
        self
    }
}

impl Standing {
    /// Of whoever got `pages` and `notifications`.
    pub(super) fn of(pages: &[Page], notifications: &[Notification]) -> Self {
        let any_page = |outcome| pages.iter().any(|page| page.status == outcome);
        let any_sent = |stands: fn(Delivery) -> bool| {
            notifications
                .iter()
                .any(|notification| stands(notification.status))
        };
        let is_out_by = |page: &Page| page.status == Outcome::Paged && !page.channels.is_empty();
        if any_page(Outcome::Acknowledged) {
            Self::Acknowledged
        } else if any_sent(Delivery::is_out) || pages.iter().any(is_out_by) {
            Self::Told
        } else if pages.iter().any(|page| page.is_under_way)
            || any_sent(|status| status == Delivery::Sending)
        {
            Self::Sending
        } else if any_sent(|status| status == Delivery::Failed) || any_page(Outcome::Failed) {
            Self::Failed
        } else if any_page(Outcome::Paged) {
            // By a step older than the channels that steps keep: it was sent.
            Self::Told
        } else if any_page(Outcome::Skipped) {
            Self::Skipped
        } else {
            Self::Sending
        }
    }
}

impl Page {
    /// The page of `step`, of `run`.
    fn of(step: Step, run: Option<&Run>) -> Self {
        let outcome = match step.status.as_str() {
            _ if step.is_acknowledged => Outcome::Acknowledged,
            STEP_ACKNOWLEDGED => Outcome::Acknowledged,
            STEP_SKIPPED => Outcome::Skipped,
            STEP_ERROR => Outcome::Failed,
            _ => Outcome::Paged,
        };
        let is_under_way = matches!(step.status.as_str(), "Started" | "Executing");
        Self {
            policy_name: run.map(|run| run.policy_name.clone()).unwrap_or_default(),
            is_direct_page: run.is_some_and(|run| run.is_direct_page),
            status: outcome,
            is_under_way: is_under_way && step.channels.is_empty(),
            id: step.id,
            run_id: step.run_id,
            status_message: step.status_message,
            channels: step.channels,
            paged_at: step.created_at,
            acknowledged_at: step.acknowledged_at,
            why: step.why,
            covering_for_name: step.covering_for_name,
        }
    }
}

impl Target {
    /// The target of `step`, of `run`.
    fn of(step: Step, run: Option<&Run>) -> Self {
        Self {
            policy_name: run.map(|run| run.policy_name.clone()).unwrap_or_default(),
            is_direct_page: run.is_some_and(|run| run.is_direct_page),
            id: step.id,
            run_id: step.run_id,
            status_message: step.status_message,
            at: step.created_at,
            why: step.why,
        }
    }
}

impl Notification {
    fn of(log: Log) -> Self {
        let channel = channel_of(&log);
        let line = StatusLine::of(log.kind, &log.status, log.status_message.as_deref());
        let status = Delivery::of(log.kind, &log.status, line);
        let says_why = matches!(status, Delivery::Failed | Delivery::NotAnswered);
        let status_message = log.status_message.filter(|_| says_why);
        Self {
            channel,
            id: log.id,
            kind: log.kind,
            status,
            log_status: LogStatus {
                kind: log.kind,
                status: log.status,
                line,
            },
            error_code: status_message.as_ref().and(log.error_code),
            status_message,
            workspace_type: log.workspace_type,
            sent_at: log.created_at,
            is_on_call_page: log.is_on_call_page,
        }
    }
}

/// The channel a notification went out by, in the words of a page's channels.
pub(super) fn channel_of(log: &Log) -> &'static str {
    let channel = match (log.kind, log.workspace_type.as_deref()) {
        // No page goes out by it, and the Dashboard names it as it is.
        (LogKind::Workspace, Some("Matrix")) => return "Matrix",
        (LogKind::Workspace, Some("MicrosoftTeams")) => OnCallPageChannel::MicrosoftTeams,
        (LogKind::Workspace, Some("Mattermost")) => OnCallPageChannel::Mattermost,
        (LogKind::Workspace, _) => OnCallPageChannel::Slack,
        (LogKind::Email, _) => OnCallPageChannel::Email,
        (LogKind::Sms, _) => OnCallPageChannel::Sms,
        (LogKind::Call, _) => OnCallPageChannel::Call,
        (LogKind::Push, _) => OnCallPageChannel::Push,
        (LogKind::WhatsApp, _) => OnCallPageChannel::WhatsApp,
        (LogKind::Telegram, _) => OnCallPageChannel::Telegram,
        (LogKind::Webhook, _) => OnCallPageChannel::Webhook,
    };
    channel.as_str()
}

/// When the first and the last of these were; empty when there is none.
fn first_and_last(pages: &[Page], notifications: &[Notification]) -> (String, String) {
    let times = || {
        let paged = pages.iter().map(|page| &page.paged_at);
        paged.chain(
            notifications
                .iter()
                .map(|notification| &notification.sent_at),
        )
    };
    let said = |at: Option<&String>| at.cloned().unwrap_or_default();
    (said(times().min()), said(times().max()))
}

fn count_failed(notifications: &[Notification]) -> usize {
    let failed = |notification: &&Notification| notification.status == Delivery::Failed;
    notifications.iter().filter(failed).count()
}
