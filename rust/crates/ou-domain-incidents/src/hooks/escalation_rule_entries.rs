//! What an on-call policy's feed and its Slack, Microsoft Teams, Mattermost and Matrix channels are
//! told when somebody, a team or a schedule is added to one of its escalation rules, or taken out
//! of it (Node's `OnCallDutyPolicyEscalationRuleUserService`, `OnCallDutyPolicyEscalationRuleTeamService`
//! and `OnCallDutyPolicyEscalationRuleScheduleService`).
//!
//! The feed keeps which rule and its order; the channels hear who or what, and the policy
//! (`OnCallChatText.policyChange`), opening with who made the change - a person the change names
//! is named as each workspace knows them (`OnCallChatByWorkspace`). Every row is told, whoever else
//! on the rule names the same person: it is a change to the policy.

use crate::policy_runs::chat_people::{name_in_feed, ChatPeople};
use crate::policy_runs::chat_text::{self, policy_change};
use crate::policy_runs::policy_notices::RuleRow;
use crate::policy_runs::rule_reach::RuleIds;
pub(super) use crate::policy_runs::rule_reach::RuleTargetKind;
use ou_db_pg::relation_id::read as read_id;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::{PgRow, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{GRAY_500, RED_500};
use ou_model_hooks::feed_posts::{entry_message, EntryAuthor};
use ou_model_hooks::incident_feed::FeedApiKeyActor;
use ou_model_hooks::js;
use ou_model_hooks::record_entries::{RecordEntry, RecordFeeds};
use ou_schema_ir::PgTableDescriptor;
use ou_workers::notices_on_their_way;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// Whether what a row pages was added to its rule, or taken out of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RuleChange {
    /// Added; for a schedule, whether nobody is on call in it now.
    Added {
        is_nobody_on_call: bool,
    },
    Removed,
}

/// What a row of an escalation rule's people, teams or schedules is read with to tell of it: its
/// policy's name, its rule's name and order, its team's or schedule's name, and who added it.
pub(super) fn select(kind: RuleTargetKind, table: &PgTableDescriptor) -> Map<String, Value> {
    let (column, relation) = kind.columns();
    let mut select = Map::new();
    let mut read = |name: &str, value: Value| {
        let is_there = table.find_column(name).is_some()
            || table
                .relations()
                .iter()
                .any(|known| known.property_name == name);
        if is_there {
            select.insert(name.to_string(), value);
        }
    };
    for name in [
        "_id",
        "projectId",
        "onCallDutyPolicyId",
        "onCallDutyPolicyEscalationRuleId",
        "createdByUserId",
        "pageNextInRotation",
        column,
    ] {
        read(name, json!(true));
    }
    read("onCallDutyPolicy", json!({ "_id": true, "name": true }));
    read(
        "onCallDutyPolicyEscalationRule",
        json!({ "_id": true, "name": true, "order": true }),
    );
    if kind != RuleTargetKind::User {
        read(relation, json!({ "_id": true, "name": true }));
    }
    select
}

/// A row of an escalation rule's people, teams or schedules, as its policy is told of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RuleTarget {
    kind: RuleTargetKind,
    project_id: Uuid,
    policy_id: Uuid,
    /// The policy's name; none when it was not read.
    policy_name: Option<String>,
    rule_name: String,
    rule_order: String,
    /// The person, team or schedule it pages.
    target_id: Uuid,
    /// The team's or the schedule's name; none when it was not read.
    target_name: Option<String>,
    /// A schedule's next in rotation, the backup after whoever is on call, rather than them.
    pages_next_in_rotation: bool,
    /// Who added it.
    pub(super) created_by_user_id: Option<String>,
}

fn id_in(row: &PgRow, column: &str) -> Option<Uuid> {
    row.get(column)
        .and_then(read_id)
        .and_then(|id| Uuid::parse_str(id.trim()).ok())
}

/// What a relation of `row` holds under `key`, as text: a name, an order.
fn related_text(row: &PgRow, relation: &str, key: &str) -> Option<String> {
    match row.get(relation)?.get(key)? {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        other => Some(js::to_string(other)),
    }
}

impl RuleTarget {
    /// Reads it from a row read with [`select`]; none for a row that names no project, policy or
    /// what it pages.
    pub(super) fn of(kind: RuleTargetKind, row: &PgRow) -> Option<Self> {
        let (column, relation) = kind.columns();
        Some(Self {
            kind,
            project_id: id_in(row, "projectId")?,
            policy_id: id_in(row, "onCallDutyPolicyId")?,
            policy_name: related_text(row, "onCallDutyPolicy", "name"),
            rule_name: related_text(row, "onCallDutyPolicyEscalationRule", "name")
                .unwrap_or_default(),
            rule_order: related_text(row, "onCallDutyPolicyEscalationRule", "order")
                .unwrap_or_default(),
            target_id: id_in(row, column)?,
            target_name: related_text(row, relation, "name"),
            pages_next_in_rotation: row.get("pageNextInRotation") == Some(&json!(true)),
            created_by_user_id: row
                .get("createdByUserId")
                .and_then(read_id)
                .filter(|id| !id.is_empty()),
        })
    }

    /// The row `id` of `rule`, as whomever it pages is told of it.
    pub(super) fn row(&self, id: Uuid, rule: Uuid) -> RuleRow {
        RuleRow {
            id,
            kind: self.kind,
            ids: RuleIds {
                project: self.project_id,
                policy: self.policy_id,
                rule,
            },
            policy_name: self.policy_name.clone().unwrap_or_default(),
            rule_name: self.rule_name.clone(),
            rule_order: self.rule_order.parse().ok(),
            target: self.target_id,
            target_name: self.target_name.clone().unwrap_or_default(),
            pages_next_in_rotation: self.pages_next_in_rotation,
        }
    }

    /// The policy's page in the Dashboard.
    fn link(&self, feeds: &RecordFeeds) -> String {
        feeds.link(&self.record())
    }

    fn record(&self) -> WorkspaceRecord {
        WorkspaceRecord::new(
            self.project_id.to_string(),
            WorkspaceEventType::OnCallDutyPolicy,
            self.policy_id.to_string(),
        )
    }

    /// The policy's name as its entry says it: a removal names one it could not read.
    fn policy_name(&self, change: RuleChange) -> &str {
        match (&self.policy_name, change) {
            (Some(name), _) if !name.is_empty() => name,
            (_, RuleChange::Removed) => "No name provided",
            _ => "",
        }
    }
}

fn md(literals: &[&str], values: &[MarkdownArg<'_>]) -> MarkdownText {
    FeedMarkdown::template(literals, values)
}

fn m(text: &MarkdownText) -> MarkdownArg<'_> {
    MarkdownArg::Markdown(text)
}

fn t(text: &str) -> MarkdownArg<'_> {
    MarkdownArg::Text(text)
}

/// What a row's change is filed as, its emoji, and its colour in the feed.
fn kind_of(target: &RuleTarget, change: RuleChange) -> (&'static str, &'static str, &'static str) {
    let added = matches!(change, RuleChange::Added { .. });
    let color = match change {
        RuleChange::Added {
            is_nobody_on_call: true,
        } if target.kind == RuleTargetKind::Schedule => RED_500,
        RuleChange::Added { .. } => GRAY_500,
        RuleChange::Removed => RED_500,
    };
    let (event_type, emoji) = match (target.kind, added) {
        (RuleTargetKind::User, true) => ("UserAdded", "👨🏻‍💻"),
        (RuleTargetKind::User, false) => ("UserRemoved", "👨🏻‍💻"),
        (RuleTargetKind::Team, true) => ("TeamAdded", "👨🏻‍👩🏻‍👦🏻"),
        (RuleTargetKind::Team, false) => ("TeamRemoved", "👨🏻‍👩🏻‍👦🏻"),
        (RuleTargetKind::Schedule, true) => ("OnCallDutyScheduleAdded", "📅"),
        (RuleTargetKind::Schedule, false) => ("OnCallDutyScheduleRemoved", "📅"),
    };
    (event_type, emoji, color)
}

/// What the policy's feed says of the change: `person` is the person the row pages, as the feed
/// names them, for a row of the rule's people.
fn feed_markdown(
    target: &RuleTarget,
    change: RuleChange,
    person: &MarkdownText,
    link: &str,
) -> MarkdownText {
    let policy = target.policy_name(change);
    let (rule, order) = (target.rule_name.as_str(), target.rule_order.as_str());
    let name = target.target_name.as_deref().unwrap_or_default();
    let next = if target.pages_next_in_rotation {
        " (next in rotation)"
    } else {
        ""
    };
    match (target.kind, change) {
        (RuleTargetKind::User, RuleChange::Added { .. }) => md(
            &[
                "👨🏻‍💻 Added **",
                "** to the [On-Call Policy ",
                "](",
                ") escalation rule **",
                "** with order **",
                "**.",
            ],
            &[m(person), t(policy), t(link), t(rule), t(order)],
        ),
        (RuleTargetKind::User, RuleChange::Removed) => md(
            &[
                "👨🏻‍💻 Removed **",
                "** from the [On-Call Policy ",
                "](",
                ") for escalation rule ",
                " with order ",
                ".",
            ],
            &[m(person), t(policy), t(link), t(rule), t(order)],
        ),
        (RuleTargetKind::Team, RuleChange::Added { .. }) => md(
            &[
                "👨🏻‍👩🏻‍👦🏻 Added team **",
                "** from the [On-Call Policy ",
                "](",
                ") escalation rule **",
                "** with order **",
                "**.",
            ],
            &[t(name), t(policy), t(link), t(rule), t(order)],
        ),
        (RuleTargetKind::Team, RuleChange::Removed) => md(
            &[
                "👨🏻‍👩🏻‍👦🏻 Removed team **",
                "** from the [On-Call Policy ",
                "](",
                ") and escalation rule ",
                " with order ",
                ".",
            ],
            &[t(name), t(policy), t(link), t(rule), t(order)],
        ),
        (RuleTargetKind::Schedule, RuleChange::Added { is_nobody_on_call }) => {
            let no_coverage = if is_nobody_on_call {
                " ⚠️ **No one is currently on call in this schedule**, so alerts escalating to this rule will not notify anyone until coverage resumes."
            } else {
                ""
            };
            let opening = format!("**{next} from the [On-Call Policy ");
            let closing = format!("**.{no_coverage}");
            md(
                &[
                    "📅 Added on-call schedule **",
                    opening.as_str(),
                    "](",
                    ") escalation rule **",
                    "** with order **",
                    closing.as_str(),
                ],
                &[t(name), t(policy), t(link), t(rule), t(order)],
            )
        }
        (RuleTargetKind::Schedule, RuleChange::Removed) => {
            let opening = format!("**{next} from the [On-Call Policy ");
            md(
                &[
                    "📅 Removed on-call schedule **",
                    opening.as_str(),
                    "](",
                    ") escalation rule ",
                    " with order ",
                    ".",
                ],
                &[t(name), t(policy), t(link), t(rule), t(order)],
            )
        }
    }
}

/// Who or what the channels hear was added or removed: `person` the person, as the line names
/// them where it goes.
fn what_changed(target: &RuleTarget, person: &MarkdownText) -> MarkdownText {
    let name = target.target_name.as_deref().unwrap_or_default();
    match target.kind {
        RuleTargetKind::User => md(&["**", "**"], &[m(person)]),
        RuleTargetKind::Team => md(&["team **", "**"], &[t(name)]),
        RuleTargetKind::Schedule if target.pages_next_in_rotation => {
            md(&["schedule **", "** (next in rotation)"], &[t(name)])
        }
        RuleTargetKind::Schedule => md(&["schedule **", "**"], &[t(name)]),
    }
}

/// The channels' line: who or what, and the policy; for a schedule added with nobody on call in
/// it, that nobody is.
fn chat_markdown(
    target: &RuleTarget,
    change: RuleChange,
    person: &MarkdownText,
    policy: &MarkdownText,
) -> MarkdownText {
    let (_, emoji, _) = kind_of(target, change);
    let nobody = md(&["⚠️ Nobody is on call in it right now."], &[]);
    let then = matches!(
        change,
        RuleChange::Added {
            is_nobody_on_call: true
        }
    ) && target.kind == RuleTargetKind::Schedule;
    policy_change(
        emoji,
        matches!(change, RuleChange::Added { .. }),
        &what_changed(target, person),
        policy,
        then.then_some(&nobody),
    )
}

/// Tells the policy's feed of `change` to `target`, made by `author`, and then its channels behind
/// whoever made it. A team or a schedule whose name could not be read is told of nowhere, as Node
/// told of none.
pub(super) async fn tell(
    feeds: &RecordFeeds,
    service: &PgService,
    target: &RuleTarget,
    change: RuleChange,
    author: Option<String>,
) {
    if target.kind != RuleTargetKind::User
        && change == RuleChange::Removed
        && target.target_name.is_none()
    {
        return;
    }
    let author = author.filter(|author| !author.is_empty());
    let link = target.link(feeds);
    let person = if target.kind == RuleTargetKind::User {
        name_in_feed(
            service,
            &feeds.dashboard_url,
            target.project_id,
            target.target_id,
        )
        .await
    } else {
        MarkdownText::default()
    };
    let (event_type, _, color) = kind_of(target, change);
    let entry = RecordEntry::new(
        event_type,
        feed_markdown(target, change, &person, &link).into_string(),
    )
    .color(color)
    .made_by_actor(author.clone(), FeedApiKeyActor::default());
    if feeds.write(service, &target.record(), entry).await {
        let (feeds, service, target) = (feeds.clone(), service.clone(), target.clone());
        notices_on_their_way::start_in_turn(target.policy_id, async move {
            let policy = chat_text::policy(target.policy_name(change), &link, None);
            post(
                &feeds,
                &service,
                &target,
                change,
                (&person, &policy),
                author,
            )
            .await;
        });
    }
}

/// Posts what [`tell`] says to the policy's channels: `person`, whom the row pages, is named in
/// each workspace's line as that workspace knows them.
async fn post(
    feeds: &RecordFeeds,
    service: &PgService,
    target: &RuleTarget,
    change: RuleChange,
    (person, policy): (&MarkdownText, &MarkdownText),
    author: Option<String>,
) {
    let (event_type, ..) = kind_of(target, change);
    let chat = chat_markdown(target, change, person, policy);
    let author = EntryAuthor {
        user_id: author,
        ..EntryAuthor::default()
    };
    let mut message = entry_message(target.record(), event_type, chat.into_string(), author);
    if target.kind == RuleTargetKind::User {
        let people = ChatPeople {
            service,
            workspaces: feeds.workspace_messaging.as_ref(),
            dashboard_url: &feeds.dashboard_url,
        };
        message.markdown_by_workspace_type = people
            .lines_by_workspace(target.project_id, &[target.target_id], |names| {
                let person = names.first().cloned().unwrap_or_default();
                chat_markdown(target, change, &person, policy)
            })
            .await;
    }
    feeds.workspace_messaging.post_message(&message).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINK: &str = "https://ou.test/dashboard/p/on-call-duty/policies/x";

    fn target(kind: RuleTargetKind, row: Value) -> RuleTarget {
        let mut full = json!({
            "projectId": "11111111-1111-4111-8111-111111111111",
            "onCallDutyPolicyId": "22222222-2222-4222-8222-222222222222",
            "userId": "33333333-3333-4333-8333-333333333333",
            "teamId": "33333333-3333-4333-8333-333333333333",
            "onCallDutyPolicyScheduleId": "33333333-3333-4333-8333-333333333333",
            "onCallDutyPolicy": { "name": "Payments" },
            "onCallDutyPolicyEscalationRule": { "name": "Level 1", "order": 1 },
            "team": { "name": "SRE" },
            "onCallDutyPolicySchedule": { "name": "Primary" },
        });
        for (key, value) in row.as_object().into_iter().flatten() {
            full[key] = value.clone();
        }
        RuleTarget::of(kind, full.as_object().unwrap_or(&Map::new())).unwrap_or(RuleTarget {
            kind,
            project_id: Uuid::nil(),
            policy_id: Uuid::nil(),
            policy_name: None,
            rule_name: String::new(),
            rule_order: String::new(),
            target_id: Uuid::nil(),
            target_name: None,
            pages_next_in_rotation: false,
            created_by_user_id: None,
        })
    }

    fn ana() -> MarkdownText {
        md(&["[Ana](", ")"], &[t("https://ou.test/u")])
    }

    #[test]
    fn the_feed_keeps_the_rule_and_its_order_in_node_s_words() {
        let added = RuleChange::Added {
            is_nobody_on_call: false,
        };
        let user = target(RuleTargetKind::User, json!({}));
        assert_eq!(
            feed_markdown(&user, added, &ana(), LINK).as_str(),
            format!("👨🏻‍💻 Added **[Ana](https://ou.test/u)** to the [On-Call Policy Payments]({LINK}) escalation rule **Level 1** with order **1**.")
        );
        assert_eq!(
            feed_markdown(&user, RuleChange::Removed, &ana(), LINK).as_str(),
            format!("👨🏻‍💻 Removed **[Ana](https://ou.test/u)** from the [On-Call Policy Payments]({LINK}) for escalation rule Level 1 with order 1.")
        );
        let team = target(RuleTargetKind::Team, json!({ "onCallDutyPolicy": null }));
        assert_eq!(
            feed_markdown(&team, added, &MarkdownText::default(), LINK).as_str(),
            format!("👨🏻‍👩🏻‍👦🏻 Added team **SRE** from the [On-Call Policy ]({LINK}) escalation rule **Level 1** with order **1**.")
        );
        assert_eq!(
            feed_markdown(&team, RuleChange::Removed, &MarkdownText::default(), LINK).as_str(),
            format!("👨🏻‍👩🏻‍👦🏻 Removed team **SRE** from the [On-Call Policy No name provided]({LINK}) and escalation rule Level 1 with order 1.")
        );
        let schedule = target(
            RuleTargetKind::Schedule,
            json!({ "pageNextInRotation": true }),
        );
        assert_eq!(
            feed_markdown(
                &schedule,
                RuleChange::Added {
                    is_nobody_on_call: true
                },
                &MarkdownText::default(),
                LINK
            )
            .as_str(),
            format!("📅 Added on-call schedule **Primary** (next in rotation) from the [On-Call Policy Payments]({LINK}) escalation rule **Level 1** with order **1**. ⚠️ **No one is currently on call in this schedule**, so alerts escalating to this rule will not notify anyone until coverage resumes.")
        );
        assert_eq!(
            feed_markdown(&schedule, RuleChange::Removed, &MarkdownText::default(), LINK).as_str(),
            format!("📅 Removed on-call schedule **Primary** (next in rotation) from the [On-Call Policy Payments]({LINK}) escalation rule Level 1 with order 1.")
        );
    }

    #[test]
    fn the_channels_hear_who_or_what_and_the_policy() {
        let policy = chat_text::policy("Payments", LINK, None);
        let user = target(RuleTargetKind::User, json!({}));
        let bob = md(&["@", ""], &[t("bob")]);
        assert_eq!(
            chat_markdown(&user, RuleChange::Removed, &bob, &policy).as_str(),
            format!("👨🏻‍💻 Removed **@bob** from on-call policy [Payments]({LINK}).")
        );
        let schedule = target(RuleTargetKind::Schedule, json!({}));
        let nobody = RuleChange::Added {
            is_nobody_on_call: true,
        };
        assert_eq!(
            chat_markdown(&schedule, nobody, &MarkdownText::default(), &policy).as_str(),
            format!("📅 Added schedule **Primary** to on-call policy [Payments]({LINK}). ⚠️ Nobody is on call in it right now.")
        );
        assert_eq!(kind_of(&schedule, nobody).2, RED_500);
        let team = target(RuleTargetKind::Team, json!({}));
        assert_eq!(
            kind_of(
                &team,
                RuleChange::Added {
                    is_nobody_on_call: true
                }
            ),
            ("TeamAdded", "👨🏻‍👩🏻‍👦🏻", GRAY_500)
        );
    }

    #[test]
    fn a_row_names_its_policy_rule_and_what_it_pages() {
        assert_eq!(
            RuleTarget::of(RuleTargetKind::Team, &Map::new()),
            None,
            "a row with nothing to name"
        );
        let schedule = target(
            RuleTargetKind::Schedule,
            json!({ "createdByUserId": "44444444-4444-4444-8444-444444444444" }),
        );
        assert_eq!(schedule.rule_order, "1");
        assert_eq!(schedule.target_name.as_deref(), Some("Primary"));
        assert_eq!(
            schedule.created_by_user_id.as_deref(),
            Some("44444444-4444-4444-8444-444444444444")
        );
    }
}
