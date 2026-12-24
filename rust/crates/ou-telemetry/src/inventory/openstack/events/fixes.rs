//! The change events of a fix OneUptime AI made on an OpenStack cloud, and its line on the
//! cloud's feed (Node's `OpenStackFixChangeEntries`): one event for each part it was about, so
//! each part's Feed tab and its charts say it, in the attributes those read. Each says who
//! approved it, or that nobody was asked: who decided this is the first question of a person
//! who sees a change to production.

use super::{
    attribute, change_attribute, short_host_name, CHART_HOST_ATTRIBUTE, CHART_ID_ATTRIBUTE,
    CLOUD_FEED, CLOUD_LOG_ATTRIBUTE, CLOUD_PROVIDER, EVENT_HOST_ATTRIBUTE, EVENT_SERVICE_ATTRIBUTE,
    RESOURCE_TYPE,
};
use crate::change_detection::own_change_entries::{
    attribute as own_attribute, attributes, clamp, AiCommand, BY_ONEUPTIME_AI, MAX_TEXT_LENGTH,
};
use crate::inventory::openstack::kind;
use chrono::SecondsFormat;
use ou_config::js;
use ou_db_ch::change_events::{
    ParsedChangeEventEntry, MAX_CHANGE_EVENT_DESCRIPTION_LENGTH, MAX_CHANGE_EVENT_TITLE_LENGTH,
};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{create_feed_item, FeedItem, RED_500};
use ou_resource_policy::openstack::OpenStackChange;
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

/// `OPENSTACK_REACH_LINE_PREFIX`: what a line of an agent's answer starts with that says what a
/// change touches.
const REACH_LINE: &str = "oneuptime-openstack-reach ";
/// The longest reason an event keeps.
const MAX_FAILURE_LENGTH: usize = 1000;
/// `OpenStackCloudFeedEventType.AiFix`.
const AI_FIX: &str = "AiFix";
const NOVA_COMPUTE: &str = "nova-compute";

/// How a fix ended (`OpenStackFixOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    /// The API took every call, which is what "ran" can mean here.
    Accepted,
    /// It ran, and at least one call was refused or got no answer.
    Failed,
    /// It never reached the API: its agent refused it, or no agent took it.
    DidNotRun,
}

/// Who pressed Approve, and where (`OpenStackFixApproval`).
#[derive(Debug, Clone)]
pub(crate) struct Approval {
    pub(crate) user_id: Uuid,
    pub(crate) name: Option<String>,
    /// The dashboard, Slack or Microsoft Teams.
    pub(crate) from: Option<String>,
}

/// A fix that ended (`OpenStackFix`).
#[derive(Debug)]
pub(crate) struct Fix<'a> {
    pub(crate) command: &'a AiCommand,
    pub(crate) change: &'a OpenStackChange,
    /// The name the cloud's telemetry and its parts' feeds go by.
    pub(crate) cloud_name: &'a str,
    pub(crate) region: Option<&'a str>,
    /// What its agent answered.
    pub(crate) output: &'a str,
    pub(crate) exit_code: Option<i32>,
    /// Why it failed or did not run, in its agent's words.
    pub(crate) failure: Option<String>,
    /// Nobody, when the cloud's mode ran it unattended.
    pub(crate) approval: Option<Approval>,
    /// Whether it undoes a fix that did not help. The approval of the fix covers it.
    pub(crate) is_rollback: bool,
}

/// An instance as the agent read it before it changed it (`OpenStackReachInstance`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ReadInstance<'a> {
    name: Option<&'a str>,
    project_id: Option<&'a str>,
    host: Option<&'a str>,
}

/// The words of the lines of `output` that say `what` a change touches: a word of its own each,
/// and at the end what may hold spaces. A missing one is a dash (`readOpenStackChangeReach`).
fn reach_lines<'a>(output: &'a str, what: &'a str) -> impl Iterator<Item = Vec<&'a str>> {
    output.split('\n').filter_map(move |line| {
        let line = line.strip_prefix(REACH_LINE)?;
        let said = line.strip_prefix(what)?.strip_prefix(' ')?;
        Some(said.splitn(6, ' ').collect())
    })
}

fn unless_dash<'a>(words: &[&'a str], at: usize) -> Option<&'a str> {
    let word = words.get(at)?.trim_end_matches('\r');
    (!word.is_empty() && word != "-").then_some(word)
}

impl Fix<'_> {
    fn outcome(&self) -> Outcome {
        if self.command.has_succeeded {
            Outcome::Accepted
        } else if self.exit_code.is_none() && js::trim(self.output).is_empty() {
            Outcome::DidNotRun
        } else {
            Outcome::Failed
        }
    }

    /// The instance `id`, as far as the agent's answer tells of it.
    fn read_instance(&self, id: &str) -> Option<ReadInstance<'_>> {
        reach_lines(self.output, "instance")
            .find(|words| words.len() == 6 && words[0] == id)
            .map(|words| ReadInstance {
                name: unless_dash(&words, 5),
                project_id: unless_dash(&words, 1),
                host: unless_dash(&words, 2),
            })
    }

    /// The binary and the host of the network agent it changed, as far as they were read.
    fn read_network_agent(&self) -> (Option<&str>, Option<&str>) {
        reach_lines(self.output, "agent")
            .find(|words| words.len() >= 3)
            .map_or((None, None), |words| {
                (unless_dash(&words, 2), unless_dash(&words, 1))
            })
    }

    /// `describeApproval`.
    fn approval_text(&self) -> String {
        let Some(approval) = &self.approval else {
            return "on its own: nobody was asked, because this cloud's fixes run it unattended"
                .to_string();
        };
        let who = approval.name.as_deref().unwrap_or("a person");
        match approval.from.as_deref().filter(|from| !from.is_empty()) {
            Some(from) => format!("approved by {who} from {from}"),
            None => format!("approved by {who}"),
        }
    }

    /// `describeWhatHappened`.
    fn what_happened(&self, what: &str) -> String {
        match self.outcome() {
            Outcome::Accepted if self.is_rollback => {
                format!("OneUptime AI rolled back with {what}")
            }
            Outcome::Accepted => format!("OneUptime AI ran {what}"),
            Outcome::Failed => {
                format!("OneUptime AI's {what} failed, and may have changed something")
            }
            Outcome::DidNotRun => {
                format!("OneUptime AI's {what} did not run, and changed nothing")
            }
        }
    }

    /// What every one of its change events says (`commonAttributes`).
    fn common_attributes(&self) -> BTreeMap<String, String> {
        let command = self.command;
        let outcome = self.outcome();
        let some = |text: &str| Some(text.to_string());
        let id = |id: Option<Uuid>| id.map(|id| id.to_string());
        let approval = self.approval.as_ref();
        let approved_by = approval.and_then(|approval| approval.name.clone());
        attributes([
            (change_attribute::SOURCE, some(BY_ONEUPTIME_AI)),
            ("oneuptime.change.made_by", some(BY_ONEUPTIME_AI)),
            (
                change_attribute::STATUS,
                some(match outcome {
                    Outcome::Accepted => "succeeded",
                    Outcome::Failed => "failed",
                    Outcome::DidNotRun => "cancelled",
                }),
            ),
            (
                own_attribute::COMMAND,
                Some(clamp(&command.command, MAX_TEXT_LENGTH)),
            ),
            (change_attribute::RESOURCE_TYPE, some(RESOURCE_TYPE)),
            (
                change_attribute::RESOURCE_ID,
                id(command.resource.as_ref().map(|(_, id)| *id)),
            ),
            (change_attribute::CLOUD_PROVIDER, some(CLOUD_PROVIDER)),
            (change_attribute::CLOUD_OPERATION, some(&self.change.route)),
            ("oneuptime.runner_job.id", id(Some(command.job_id))),
            (
                "oneuptime.ai.step",
                some(if self.is_rollback { "rollback" } else { "fix" }),
            ),
            // As a chart of the cloud is filtered, whichever spelling it uses.
            ("openstack.cloud.name", some(self.cloud_name)),
            (CLOUD_LOG_ATTRIBUTE, some(self.cloud_name)),
            (
                attribute::OUTCOME,
                some(if outcome == Outcome::Accepted {
                    "succeeded"
                } else {
                    "failed"
                }),
            ),
            // Who, for the feed's own column: who said yes, or OneUptime AI when nobody did.
            (
                change_attribute::CLOUD_ACTOR,
                approved_by.clone().or_else(|| some("OneUptime AI")),
            ),
            ("oneuptime.change.approved_by", approved_by),
            (
                "oneuptime.change.approved_by_user_id",
                id(approval.map(|approval| approval.user_id)),
            ),
            (
                "oneuptime.change.approved_from",
                approval.and_then(|approval| approval.from.clone()),
            ),
            (
                change_attribute::CLOUD_REGION,
                self.region.map(str::to_string),
            ),
            (
                "oneuptime.auto_remediation_suggestion.id",
                id(command.suggestion_id),
            ),
            (own_attribute::AI_RUN_ID, id(command.ai_run_id)),
            (own_attribute::INCIDENT_ID, id(command.incident_id)),
            (own_attribute::ALERT_ID, id(command.alert_id)),
        ])
    }

    /// `buildEntry`: that `what` ran on one part, which `part` says.
    fn entry(&self, what: &str, part: BTreeMap<String, String>) -> ParsedChangeEventEntry {
        let approval = self.approval_text();
        let mut description = vec![
            clamp(&self.command.command, MAX_TEXT_LENGTH),
            format!("It was {approval}."),
        ];
        if let Some(failure) = self.failure.as_deref().filter(|text| !text.is_empty()) {
            description.push(clamp(failure, MAX_FAILURE_LENGTH));
        }
        let mut attributes = self.common_attributes();
        attributes.extend(part);
        ParsedChangeEventEntry {
            time: Some(self.command.at),
            event_type: if self.is_rollback {
                "rollback"
            } else {
                "remediation"
            }
            .to_string(),
            title: clamp(
                &format!("{}, {approval}", self.what_happened(what)),
                MAX_CHANGE_EVENT_TITLE_LENGTH,
            ),
            description: clamp(&description.join("\n"), MAX_CHANGE_EVENT_DESCRIPTION_LENGTH),
            attributes,
        }
    }

    /// `instanceEntry`.
    fn instance_entry(&self, id: &str) -> ParsedChangeEventEntry {
        let read = self.read_instance(id);
        let name = read.and_then(|read| read.name).unwrap_or(id);
        let host = read.and_then(|read| read.host);
        let some = |text: &str| Some(text.to_string());
        self.entry(
            &format!("{} on {name}", self.change.route),
            attributes([
                (change_attribute::CLOUD_RESOURCE_ID, some(id)),
                (change_attribute::CLOUD_RESOURCE_NAME, some(name)),
                (attribute::PART_KIND, some(kind::INSTANCE)),
                (attribute::PART_ID, some(id)),
                (attribute::PART_NAME, some(name)),
                (CHART_ID_ATTRIBUTE, some(id)),
                ("openstack.instance_id", some(id)),
                (
                    "openstack.project_id",
                    read.and_then(|read| read.project_id).map(str::to_string),
                ),
                // The hypervisor it was on says this too.
                (
                    EVENT_HOST_ATTRIBUTE,
                    host.map(|host| short_host_name(host).to_string()),
                ),
                (CHART_HOST_ATTRIBUTE, host.map(str::to_string)),
            ]),
        )
    }

    /// `buildOpenStackFixChangeEntries`: one event for each instance it names, or the one for
    /// the service or the network agent it changes.
    pub(crate) fn entries(&self) -> Vec<ParsedChangeEventEntry> {
        let change = self.change;
        if !change.instance_ids.is_empty() {
            return change
                .instance_ids
                .iter()
                .map(|id| self.instance_entry(id))
                .collect();
        }
        let some = |text: &str| Some(text.to_string());
        if let Some(host) = &change.service_host {
            return vec![self.entry(
                &format!("{} on {host}", change.route),
                attributes([
                    (attribute::PART_KIND, some(kind::SERVICE)),
                    (attribute::PART_NAME, some(NOVA_COMPUTE)),
                    (EVENT_SERVICE_ATTRIBUTE, some(NOVA_COMPUTE)),
                    (EVENT_HOST_ATTRIBUTE, some(short_host_name(host))),
                    (CHART_HOST_ATTRIBUTE, some(host)),
                ]),
            )];
        }
        let Some(id) = &change.agent_id else {
            return Vec::new();
        };
        let (binary, host) = self.read_network_agent();
        let on_host = host.map(|host| format!(" on {host}")).unwrap_or_default();
        vec![self.entry(
            &format!("{} on {}{on_host}", change.route, binary.unwrap_or(id)),
            attributes([
                (attribute::PART_KIND, some(kind::SERVICE)),
                (attribute::PART_ID, some(id)),
                (change_attribute::CLOUD_RESOURCE_ID, some(id)),
                (attribute::PART_NAME, binary.map(str::to_string)),
                (EVENT_SERVICE_ATTRIBUTE, binary.map(str::to_string)),
                (
                    EVENT_HOST_ATTRIBUTE,
                    host.map(|host| short_host_name(host).to_string()),
                ),
                (CHART_HOST_ATTRIBUTE, host.map(str::to_string)),
            ]),
        )]
    }

    /// `describeOpenStackFixForFeed`, and the command.
    fn feed_line(&self) -> MarkdownText {
        let change = self.change;
        let what = match (change.instance_ids.len(), &change.service_host) {
            (0..=1, Some(host)) => format!("{} on {host}", change.route),
            (0..=1, None) => change.route.clone(),
            (instances, _) => format!("{} on {instances} instances", change.route),
        };
        let said = format!("{}, {}.", self.what_happened(&what), self.approval_text());
        let command = FeedMarkdown::code(&self.command.command);
        FeedMarkdown::template(
            &["", " ", ""],
            &[MarkdownArg::Text(&said), MarkdownArg::Markdown(&command)],
        )
    }

    /// Its line on the cloud's feed. A line that could not be written is logged.
    pub(crate) async fn write_feed_line(&self, pool: &PgPool) {
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::without_key(),
        );
        let cloud_id = self.command.resource.as_ref().map(|(_, id)| id.to_string());
        let posted_at = self.command.at.to_rfc3339_opts(SecondsFormat::Millis, true);
        create_feed_item(
            &service,
            CLOUD_FEED,
            FeedItem {
                record_id: cloud_id.unwrap_or_default(),
                project_id: self.command.project_id.to_string(),
                event_type: AI_FIX.to_string(),
                feed_info_in_markdown: self.feed_line().into_string(),
                display_color: (self.outcome() != Outcome::Accepted).then(|| RED_500.to_string()),
                posted_at: Some(posted_at),
                ..FeedItem::default()
            },
        )
        .await;
    }
}

#[cfg(test)]
mod tests;
