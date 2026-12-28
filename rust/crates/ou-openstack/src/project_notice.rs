//! WHO IS TOLD WHEN A PART OF A CLOUD FAILS, AND WHY THE REST ARE NOT (Node's
//! `Types/OpenStack/OpenStackProjectNotice.ts`, and what `OpenStackProjectNotices` writes of it).
//!
//! Telling the wrong person about someone else's outage is worse than telling nobody, so this is
//! one pure answer, read by the preview an operator sees before turning a notice on, by what is
//! written down when a part fails, and by what really sends. What it holds to:
//!
//! - A notice is off until an operator has seen who it tells and turned it on, for that
//!   recipient. Change the address and it is off again: what they saw is no longer what would be
//!   told.
//! - A project is told about what it holds. An instance that names no project tells nobody, and it
//!   counts in the total so an operator can see that it does.
//! - A project the inventory doesn't hold any more is told nothing. Keystone's IDs are not reused,
//!   so what's left of a deleted project is a leftover, and its old contact is the wrong person.
//! - IDs match exactly: a project whose ID begins another's is not that project.
//! - One address is told once per project, however many times it is configured.

use crate::blast_radius::{BlastRadius, BlastRadiusProject, Count, Holdings, SomeHoldings, COUNTS};
use crate::health_rules::short_host_name;
use crate::js::iso;
use crate::status_page_service::{describe_part_to_a_project, status_page_service_of_part};
use chrono::{DateTime, Utc};
use ou_kubernetes::js_builtins::{number_to_string, trim};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Whom a notice tells (`OpenStackProjectNoticeChannel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoticeChannel {
    /// One email address.
    Email,
    /// One webhook.
    Webhook,
    /// A private status page an operator made for the project, which tells whoever may read it.
    #[serde(rename = "Status Page")]
    StatusPage,
}

/// What a notice is of (`OpenStackProjectNoticeEvent`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoticeEvent {
    /// An incident on a part the project holds something of opened.
    #[serde(rename = "Incident Opened")]
    IncidentOpened,
    /// It was resolved.
    #[serde(rename = "Incident Resolved")]
    IncidentResolved,
    /// Work is planned on parts the project holds something of.
    #[serde(rename = "Maintenance Planned")]
    MaintenancePlanned,
    /// It is over.
    #[serde(rename = "Maintenance Ended")]
    MaintenanceEnded,
}

impl NoticeEvent {
    /// The event as a delivery's row keeps it.
    pub fn as_str(self) -> &'static str {
        match self {
            NoticeEvent::IncidentOpened => "Incident Opened",
            NoticeEvent::IncidentResolved => "Incident Resolved",
            NoticeEvent::MaintenancePlanned => "Maintenance Planned",
            NoticeEvent::MaintenanceEnded => "Maintenance Ended",
        }
    }
}

/// Why a project is not told (`OpenStackProjectNotToldReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NotToldReason {
    /// No recipient is configured for this project at all, which is how most projects are.
    #[serde(rename = "No Recipient")]
    NoRecipient,
    /// Recipients exist and none is turned on.
    #[serde(rename = "Notices Off")]
    NoticesOff,
    /// Turned on, and the address has changed since an operator saw who it tells.
    #[serde(rename = "Not Previewed")]
    NotPreviewed,
    /// The inventory has no such project now.
    #[serde(rename = "Project Gone")]
    ProjectGone,
}

impl NotToldReason {
    /// The reason as a feed line says it.
    pub fn as_str(self) -> &'static str {
        match self {
            NotToldReason::NoRecipient => "No Recipient",
            NotToldReason::NoticesOff => "Notices Off",
            NotToldReason::NotPreviewed => "Not Previewed",
            NotToldReason::ProjectGone => "Project Gone",
        }
    }
}

/// What the decision reads of a notice (`OpenStackProjectNoticeRecipient`).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoticeRecipient {
    /// The notice.
    #[serde(default)]
    pub id: String,
    /// The project it is of.
    #[serde(default)]
    pub open_stack_project_id: String,
    /// The email it tells.
    #[serde(default)]
    pub email: Option<String>,
    /// The webhook it posts to.
    #[serde(default)]
    pub webhook_url: Option<String>,
    /// The status page it posts on.
    #[serde(default)]
    pub status_page_id: Option<String>,
    /// Whether it is on.
    #[serde(default)]
    pub is_enabled: Option<bool>,
    /// The recipient its preview showed, when it was turned on.
    #[serde(default)]
    pub previewed_recipient: Option<String>,
    /// When the preview was seen; `None`, or "", when it never was.
    #[serde(default)]
    pub preview_seen_at: Option<String>,
}

fn is_set(value: Option<&str>) -> bool {
    value.is_some_and(|value| !value.is_empty())
}

/// `getOpenStackNoticeChannel`: whichever one it holds, and none when it holds anything else: a
/// notice tells exactly one.
pub fn notice_channel(notice: &NoticeRecipient) -> Option<NoticeChannel> {
    let held: Vec<NoticeChannel> = [
        (is_set(notice.email.as_deref()), NoticeChannel::Email),
        (
            is_set(notice.webhook_url.as_deref()),
            NoticeChannel::Webhook,
        ),
        (
            is_set(notice.status_page_id.as_deref()),
            NoticeChannel::StatusPage,
        ),
    ]
    .into_iter()
    .filter(|(is_held, _)| *is_held)
    .map(|(_, channel)| channel)
    .collect();
    match held.as_slice() {
        [channel] => Some(*channel),
        _ => None,
    }
}

/// `getOpenStackNoticeRecipient`: the one string that says who a notice tells: what a preview is
/// of, and what two notices are the same recipient by. An email's case means nothing to anyone's
/// mail server, and a URL's does.
pub fn notice_recipient(notice: &NoticeRecipient) -> Option<String> {
    let text = |value: &Option<String>| trim(value.as_deref().unwrap_or("")).to_string();
    match notice_channel(notice)? {
        NoticeChannel::Email => Some(format!("email:{}", text(&notice.email).to_lowercase())),
        NoticeChannel::Webhook => Some(format!("webhook:{}", text(&notice.webhook_url))),
        NoticeChannel::StatusPage => Some(format!(
            "statusPage:{}",
            text(&notice.status_page_id).to_lowercase()
        )),
    }
}

/// `isOpenStackProjectNoticeArmed`: on, and for the recipient an operator saw.
pub fn is_notice_armed(notice: &NoticeRecipient) -> bool {
    let recipient = notice_recipient(notice);
    notice.is_enabled == Some(true)
        && is_set(notice.preview_seen_at.as_deref())
        && recipient.is_some()
        && notice.previewed_recipient == recipient
}

/// A project told, by one of its notices (`OpenStackProjectTold`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectTold {
    /// The notice that tells it.
    pub notice: NoticeRecipient,
    /// The project, with what it holds on the part.
    pub project: BlastRadiusProject,
}

/// A project not told, and why (`OpenStackProjectNotTold`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectNotTold {
    /// The project.
    pub project_id: String,
    /// Its name.
    pub name: Option<String>,
    /// Why.
    pub reason: NotToldReason,
    /// How many recipients this leaves untold, none for a project with none.
    pub recipient_count: usize,
}

/// Who a part's notices tell (`OpenStackProjectNoticeDecision`).
#[derive(Debug, Clone, PartialEq)]
pub struct NoticeDecision {
    /// Each project told, once per recipient.
    pub told: Vec<ProjectTold>,
    /// Each project not told, and why.
    pub not_told: Vec<ProjectNotTold>,
    /// What the part holds of no project, which nobody can be told of.
    pub of_no_project: SomeHoldings,
    /// False when what was collected can't say who is on the part, so nobody is told on a guess.
    pub is_reach_known: bool,
}

/// `getOpenStackProjectsToDecideFor`: every project a part reaches: each it holds something of,
/// past what a description names, and the one the part itself belongs to, which holds it even where
/// the radius can't say any more than that.
pub fn projects_to_decide_for(
    radius: Option<&BlastRadius>,
    owner_project_id: Option<&str>,
) -> Vec<BlastRadiusProject> {
    let mut projects: Vec<BlastRadiusProject> = Vec::new();
    for project in radius.map_or(&[][..], BlastRadius::every_named_project) {
        match projects
            .iter_mut()
            .find(|known| known.project_id == project.project_id)
        {
            Some(known) => *known = project.clone(),
            None => projects.push(project.clone()),
        }
    }
    if let Some(owner) = owner_project_id.filter(|owner| !owner.is_empty()) {
        if !projects.iter().any(|project| project.project_id == owner) {
            projects.push(BlastRadiusProject {
                project_id: owner.to_string(),
                name: None,
                domain_id: None,
                holdings: Holdings::default(),
            });
        }
    }
    projects
}

/// `getHoldingsOfNoProject`: what a radius counts past what its projects hold.
fn holdings_of_no_project(
    radius: Option<&BlastRadius>,
    projects: &[BlastRadiusProject],
) -> SomeHoldings {
    let Some(radius) = radius else {
        return SomeHoldings::default();
    };
    SomeHoldings(
        COUNTS
            .iter()
            .filter_map(|(count, ..)| {
                let named = projects
                    .iter()
                    .fold(0.0, |total, project| total + project.holdings.get(*count));
                let all = radius.holdings.get(*count);
                (all > named).then_some((*count, all - named))
            })
            .collect(),
    )
}

/// `decideOpenStackProjectNotices`: who is told, and why the rest are not. `notices` are every
/// notice of the cloud, on or off; `existing_project_ids` the projects the inventory holds now.
pub fn decide_notices(
    radius: Option<&BlastRadius>,
    owner_project_id: Option<&str>,
    notices: &[NoticeRecipient],
    existing_project_ids: &HashSet<String>,
) -> NoticeDecision {
    let projects = projects_to_decide_for(radius, owner_project_id);
    let mut decision = NoticeDecision {
        told: Vec::new(),
        not_told: Vec::new(),
        of_no_project: holdings_of_no_project(radius, &projects),
        is_reach_known: radius.is_some_and(|radius| radius.is_known)
            || owner_project_id.is_some_and(|owner| !owner.is_empty()),
    };
    for project in projects {
        let recipients: Vec<&NoticeRecipient> = notices
            .iter()
            .filter(|notice| notice.open_stack_project_id == project.project_id)
            .collect();
        let not_told = |reason: NotToldReason, recipient_count: usize| ProjectNotTold {
            project_id: project.project_id.clone(),
            name: project.name.clone(),
            reason,
            recipient_count,
        };
        if recipients.is_empty() {
            decision
                .not_told
                .push(not_told(NotToldReason::NoRecipient, 0));
            continue;
        }
        if !existing_project_ids.contains(&project.project_id) {
            decision
                .not_told
                .push(not_told(NotToldReason::ProjectGone, recipients.len()));
            continue;
        }
        let armed: Vec<&&NoticeRecipient> = recipients
            .iter()
            .filter(|notice| is_notice_armed(notice))
            .collect();
        if armed.is_empty() {
            let reason = if recipients
                .iter()
                .any(|notice| notice.is_enabled == Some(true))
            {
                NotToldReason::NotPreviewed
            } else {
                NotToldReason::NoticesOff
            };
            decision.not_told.push(not_told(reason, recipients.len()));
            continue;
        }
        let mut seen: HashSet<String> = HashSet::new();
        for notice in armed {
            let recipient = notice_recipient(notice).unwrap_or_default();
            if seen.insert(recipient) {
                decision.told.push(ProjectTold {
                    notice: (*notice).clone(),
                    project: project.clone(),
                });
            }
        }
    }
    decision
}

/// `countOpenStackProjectsNotTold`: how many of each reason, for a line that has to stay short
/// with 500 projects on a host.
pub fn count_not_told(not_told: &[ProjectNotTold]) -> Vec<(NotToldReason, usize)> {
    let mut counts: Vec<(NotToldReason, usize)> = Vec::new();
    for project in not_told {
        match counts
            .iter_mut()
            .find(|(reason, _)| *reason == project.reason)
        {
            Some(entry) => entry.1 += 1,
            None => counts.push((project.reason, 1)),
        }
    }
    counts
}

/// A part, as a notice's key and words read it.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct NoticePart<'a> {
    /// Its kind (an `OpenStackResourceKind`, or `AvailabilityZone`).
    pub kind: &'a str,
    /// Its row's id.
    pub external_id: Option<&'a str>,
    /// Its name.
    pub name: Option<&'a str>,
    /// Its region.
    pub region_name: Option<&'a str>,
}

/// `getOpenStackNoticePartKey`: what makes two incidents the same failure to whoever is told: a
/// nova-compute and its hypervisor are one machine, under two names, so the second to fire tells
/// nobody anything new.
pub fn notice_part_key(part: &NoticePart<'_>) -> String {
    fn text(value: Option<&str>) -> Option<&str> {
        value.filter(|value| !value.is_empty())
    }
    let region = part.region_name.unwrap_or("");
    if part.kind == "Hypervisor" {
        return format!(
            "host:{region}/{}",
            short_host_name(text(part.name).or(text(part.external_id)))
        );
    }
    if part.kind == "Service" && part.name == Some("nova-compute") {
        let host = part.external_id.unwrap_or("").split('/').nth(2);
        return format!("host:{region}/{}", short_host_name(host));
    }
    format!(
        "{}:{}",
        part.kind,
        text(part.external_id).or(text(part.name)).unwrap_or("")
    )
}

/// `describeDecision`: what the operator reads of who was told, short however many projects a host
/// holds; `None` when nobody is told and no project with a recipient was left untold.
pub fn describe_decision(decision: &NoticeDecision) -> Option<MarkdownText> {
    let with_recipients: Vec<ProjectNotTold> = decision
        .not_told
        .iter()
        .filter(|project| project.recipient_count > 0)
        .cloned()
        .collect();
    if decision.told.is_empty() && with_recipients.is_empty() {
        return None;
    }
    let mut told: Vec<(String, usize)> = Vec::new();
    let mut names: Vec<(String, String)> = Vec::new();
    for one in &decision.told {
        let id = &one.project.project_id;
        match told.iter_mut().find(|(known, _)| known == id) {
            Some(entry) => entry.1 += 1,
            None => told.push((id.clone(), 1)),
        }
        let name = one
            .project
            .name
            .clone()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| id.clone());
        match names.iter_mut().find(|(known, _)| known == id) {
            Some(entry) => entry.1 = name,
            None => names.push((id.clone(), name)),
        }
    }
    let mut lines: Vec<MarkdownText> = Vec::new();
    for (id, count) in &told {
        let name = names
            .iter()
            .find(|(known, _)| known == id)
            .map(|(_, name)| name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| id.clone());
        let count_text = number_to_string(*count as f64);
        lines.push(FeedMarkdown::template(
            &["Will tell ", ": ", " ", "."],
            &[
                MarkdownArg::from(&name),
                MarkdownArg::from(&count_text),
                MarkdownArg::from(if *count == 1 {
                    "recipient"
                } else {
                    "recipients"
                }),
            ],
        ));
    }
    for (reason, count) in count_not_told(&with_recipients) {
        let count_text = number_to_string(count as f64);
        lines.push(FeedMarkdown::template(
            &["Will not tell ", " ", ": ", "."],
            &[
                MarkdownArg::from(&count_text),
                MarkdownArg::from(if count == 1 { "project" } else { "projects" }),
                MarkdownArg::from(reason.as_str()),
            ],
        ));
    }
    let items: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::from).collect();
    let list = FeedMarkdown::bullet_list(&items, None);
    Some(FeedMarkdown::template(
        &["**OpenStack project notices:**\n\n", ""],
        &[MarkdownArg::from(&list)],
    ))
}

/// What a notice says, kept on its delivery (`OpenStackProjectNoticeFacts`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoticeFacts {
    /// What it is of.
    pub event: NoticeEvent,
    /// The project told.
    pub project_id: String,
    /// Its name.
    pub project_name: Option<String>,
    /// The part's kind.
    pub part_kind: String,
    /// The status page row the part is in, when it has one.
    pub service: Option<&'static str>,
    /// How the part is called to someone who only uses the cloud.
    pub part_words: &'static str,
    /// The part's region.
    pub region_name: Option<String>,
    /// A maintenance's zone.
    pub zone_name: Option<String>,
    /// What the project holds on the part.
    pub holdings: SomeHoldings,
    /// When it happened.
    pub occurred_at: String,
    /// When the work starts.
    pub starts_at: Option<String>,
    /// When it ends.
    pub ends_at: Option<String>,
}

/// What [`notice_facts`] says a notice is of.
#[derive(Debug, Clone, Copy)]
pub struct FactsOf<'a> {
    /// What happened.
    pub event: NoticeEvent,
    /// The part.
    pub part: NoticePart<'a>,
    /// A maintenance's zone.
    pub zone_name: Option<&'a str>,
    /// When.
    pub occurred_at: DateTime<Utc>,
    /// When the work starts.
    pub starts_at: Option<DateTime<Utc>>,
    /// When it ends.
    pub ends_at: Option<DateTime<Utc>>,
}

/// `factsFor`: what one project's notice says of a part: never the part's name, which OpenStack
/// itself keeps from a project.
pub fn notice_facts(told: &ProjectTold, of: &FactsOf<'_>) -> NoticeFacts {
    let text = |value: Option<&str>| value.filter(|value| !value.is_empty()).map(str::to_string);
    NoticeFacts {
        event: of.event,
        project_id: told.project.project_id.clone(),
        project_name: told.project.name.clone(),
        part_kind: of.part.kind.to_string(),
        service: status_page_service_of_part(&of.part),
        part_words: describe_part_to_a_project(&of.part),
        region_name: text(of.part.region_name),
        zone_name: text(of.zone_name),
        holdings: told.project.some_holdings(),
        occurred_at: iso(of.occurred_at),
        starts_at: of.starts_at.map(iso),
        ends_at: of.ends_at.map(iso),
    }
}

/// The counts a project's facts may name, for a reader of them.
pub fn holdings_count(holdings: &SomeHoldings, count: Count) -> f64 {
    holdings
        .0
        .iter()
        .find(|(known, _)| *known == count)
        .map_or(0.0, |(_, amount)| *amount)
}
