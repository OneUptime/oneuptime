//! What a hand-off tells the on-call policies it moves (Node's `Utils/OnCall/OnCallHandoffPosts`):
//! one entry in each policy's feed, and one line in each of its Slack, Microsoft Teams,
//! Mattermost and Matrix channels.
//!
//! A channel hears a hand-off once, in the words its notification rules chose: "now on call,
//! then Bob" where a rule posts both who is on call now and who is next, "now on call" or "next
//! on call" where one posts only that, and the gap - nobody on call, or somebody nothing pages -
//! where one posts Nobody on Call. Where a rule mentions who comes on call, the line mentions
//! them. Whoever stays on call because nothing pages the person who was to cover for them is told
//! of as one who comes on call is, and why.
//!
//! Best-effort: what goes wrong is logged, and the hand-off is told and stored all the same. The
//! channels hear of it behind whoever tells them, so a chat that does not answer keeps no schedule
//! from its new roster.

use crate::node_dates::dates_in_timezones;
use crate::policy_runs::chat_people::{with_moments_in, PolicyChannels};
use crate::policy_runs::chat_text::{self, AbsentCover, MomentText, NextPerson, NotPagedPerson};
use crate::schedule_math::ON_CALL_HOURS_SETTLE_SECONDS;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::workspace_messaging::{
    WorkspaceEventType, WorkspaceMention, WorkspaceMessage, WorkspaceRecord, WorkspaceType,
    WorkspaceUpdateKind,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{
    create_feed_item, FeedItem, GRAY_500, GREEN_500, ON_CALL_DUTY_POLICY_FEED, RED_500, YELLOW_500,
};
use ou_workers::notices_on_their_way;
use sqlx::PgPool;
use uuid::Uuid;

/// Somebody in a schedule's rotation joined the project during a shift: nobody's turn changed,
/// and a page reaches them from now on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JustJoined {
    /// Whoever is on call now.
    OnCall,
    /// Whoever is next.
    Next,
}

/// A change of who is on call in a schedule, for one policy that pages it (`OnCallHandoff`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handoff {
    /// The project.
    pub project_id: Uuid,
    /// The policy.
    pub policy_id: Uuid,
    /// Its name.
    pub policy_name: String,
    /// The schedule whose roster changed.
    pub schedule_id: Uuid,
    /// Its name.
    pub schedule_name: String,
    /// The zone its hand-offs are set in.
    pub schedule_timezone: Option<String>,
    /// Who was on call.
    pub previous_user_id: Option<Uuid>,
    /// Who was next.
    pub previous_next_user_id: Option<Uuid>,
    /// Whether it was in its off hours, and somebody was to be on call as they end.
    pub was_covered_after_off_hours: bool,
    /// Who is on call now.
    pub current_user_id: Option<Uuid>,
    /// Until when.
    pub handoff_at: Option<DateTime<Utc>>,
    /// Who is next.
    pub next_user_id: Option<Uuid>,
    /// When their shift starts.
    pub next_starts_at: Option<DateTime<Utc>>,
    /// Whether whoever is on call is a member of the project: nothing pages them otherwise.
    pub is_current_member: bool,
    /// Whether whoever is next is.
    pub is_next_member: bool,
    /// Nobody on call in the schedule's off hours, until then.
    pub off_hours_until: Option<DateTime<Utc>>,
    /// Who joined the project, when that is the change.
    pub just_joined: Option<JustJoined>,
    /// Who was to cover for whoever is on call, when nothing pages that cover.
    pub without_cover: Option<AbsentCover>,
}

/// When the on-call hours that end a schedule's off hours begin with nobody on call: the next shift
/// starts later than they do, or there is none. `None` when somebody is there, and outside off
/// hours.
pub(super) fn gap_after_off_hours(
    off_hours_until: Option<DateTime<Utc>>,
    next_starts_at: Option<DateTime<Utc>>,
) -> Option<DateTime<Utc>> {
    off_hours_until.filter(|until| {
        let settled_at = *until + Duration::seconds(ON_CALL_HOURS_SETTLE_SECONDS);
        next_starts_at.is_none_or(|starts_at| starts_at > settled_at)
    })
}

/// What a hand-off is to a policy (`OnCallHandoffChange`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    NowOnCall,
    StillOnCall,
    NextOnCall,
    NobodyOnCall,
    OffHours,
    NobodyPaged,
}

/// One line of a hand-off (`OnCallChatLine`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Line {
    NowOnCall,
    NowOnCallThenNext,
    StillOnCall,
    NextOnCall,
    NobodyOnCall,
    NobodyPaged,
    OffHours,
}

/// A line, and the channels it is for (`OnCallChatPost`): where a rule wants one of `wanted`,
/// and also one of `also_wanted` when there are any, and none of `not_wanted`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Post {
    line: Line,
    wanted: WorkspaceUpdateKind,
    also_wanted: Option<WorkspaceUpdateKind>,
    not_wanted: Option<WorkspaceUpdateKind>,
}

impl Post {
    const fn new(line: Line, wanted: WorkspaceUpdateKind) -> Self {
        Self {
            line,
            wanted,
            also_wanted: None,
            not_wanted: None,
        }
    }
}

impl Handoff {
    /// Who is next, when a line names them: not whoever is on call already.
    fn next_to_name(&self) -> Option<Uuid> {
        self.next_user_id
            .filter(|next| self.current_user_id != Some(*next))
    }

    /// When nobody is on call as the off hours end.
    fn gap_ahead(&self) -> Option<DateTime<Utc>> {
        gap_after_off_hours(self.off_hours_until, self.next_starts_at)
    }

    /// What the roster's change is to the policy; `None` when it is nothing to tell
    /// (`getChange`).
    fn change(&self, now: DateTime<Utc>) -> Option<Change> {
        match self.just_joined {
            Some(JustJoined::OnCall) => {
                return (self.current_user_id.is_some() && self.is_current_member)
                    .then_some(Change::NowOnCall)
            }
            Some(JustJoined::Next) => {
                return (self.next_to_name().is_some() && self.is_next_member)
                    .then_some(Change::NextOnCall)
            }
            None => {}
        }
        if self.previous_user_id != self.current_user_id {
            if self.current_user_id.is_some() {
                return Some(if self.is_current_member {
                    Change::NowOnCall
                } else {
                    Change::NobodyPaged
                });
            }
            return Some(if self.off_hours_until.is_some_and(|until| until > now) {
                Change::OffHours
            } else {
                Change::NobodyOnCall
            });
        }
        // Their cover would have begun, and nothing pages that cover.
        let is_uncovered = self
            .without_cover
            .as_ref()
            .is_some_and(|cover| cover.is_news);
        if is_uncovered && self.current_user_id.is_some() && self.is_current_member {
            return Some(Change::StillOnCall);
        }
        // The off hours go on, but now nobody is on call as they end.
        if self.current_user_id.is_none()
            && self.was_covered_after_off_hours
            && self.gap_ahead().is_some()
        {
            return Some(Change::OffHours);
        }
        (self.next_to_name().is_some() && self.previous_next_user_id != self.next_user_id)
            .then_some(Change::NextOnCall)
    }

    /// The lines of `change`, each for the channels that want it said that way
    /// (`getChatPosts`).
    fn posts(&self, change: Change) -> Vec<Post> {
        use WorkspaceUpdateKind::{NobodyOnCall, OnCallNext, OnCallNow};
        match change {
            Change::NobodyOnCall => vec![Post::new(Line::NobodyOnCall, NobodyOnCall)],
            Change::OffHours => {
                let mut posts = vec![Post::new(Line::OffHours, NobodyOnCall)];
                // While the off hours go on, a channel told only who is next hears it as ever.
                if self.previous_user_id.is_none()
                    && self.next_to_name().is_some()
                    && self.previous_next_user_id != self.next_user_id
                {
                    posts.push(Post {
                        not_wanted: Some(NobodyOnCall),
                        ..Post::new(Line::NextOnCall, OnCallNext)
                    });
                }
                posts
            }
            Change::NobodyPaged => vec![Post::new(Line::NobodyPaged, NobodyOnCall)],
            Change::NextOnCall => vec![Post::new(Line::NextOnCall, OnCallNext)],
            Change::StillOnCall => {
                let mut posts = vec![Post::new(Line::StillOnCall, OnCallNow)];
                if self.next_to_name().is_some() && self.previous_next_user_id != self.next_user_id
                {
                    posts.push(Post::new(Line::NextOnCall, OnCallNext));
                }
                posts
            }
            Change::NowOnCall if self.next_to_name().is_none() => {
                vec![Post::new(Line::NowOnCall, OnCallNow)]
            }
            Change::NowOnCall => {
                let mut posts = vec![
                    Post {
                        also_wanted: Some(OnCallNext),
                        ..Post::new(Line::NowOnCallThenNext, OnCallNow)
                    },
                    Post {
                        not_wanted: Some(OnCallNext),
                        ..Post::new(Line::NowOnCall, OnCallNow)
                    },
                ];
                // A channel told only who is next hears it when that changed.
                if self.previous_next_user_id != self.next_user_id {
                    posts.push(Post {
                        not_wanted: Some(OnCallNow),
                        ..Post::new(Line::NextOnCall, OnCallNext)
                    });
                }
                posts
            }
        }
    }
}

/// The people of a hand-off, as one place names them.
#[derive(Debug, Clone, Default)]
struct Named {
    /// Whoever is on call, when they are paged: a mention of them where the line mentions them.
    current: MarkdownText,
    /// The same, by name.
    current_by_name: MarkdownText,
    /// Whoever is next.
    next: NextPerson,
    /// Whoever is on call, when nothing pages them.
    not_paged: NotPagedPerson,
}

/// The policy as a line links it: with the schedule's name when the policy pages others too,
/// and without it, for a line that names the schedule itself.
#[derive(Debug, Clone, Default)]
struct PolicyNamed {
    with_schedule: MarkdownText,
    alone: MarkdownText,
}

/// `line` of `handoff` (`getLine`); empty when there is nobody to say it of.
fn say(
    line: Line,
    handoff: &Handoff,
    policy: &PolicyNamed,
    named: &Named,
    moment: MomentText<'_>,
) -> MarkdownText {
    match line {
        Line::NobodyOnCall => chat_text::nobody_on_call(
            &policy.with_schedule,
            &named.next,
            handoff.next_starts_at,
            moment,
        ),
        Line::OffHours => match handoff.gap_ahead() {
            Some(until) => chat_text::off_hours_before_a_gap(
                &policy.with_schedule,
                until,
                &named.next,
                handoff.next_starts_at,
                moment,
            ),
            None => chat_text::off_hours(
                &policy.with_schedule,
                handoff.off_hours_until,
                &named.next,
                moment,
            ),
        },
        Line::NobodyPaged => chat_text::nobody_paged(
            &policy.alone,
            &handoff.schedule_name,
            &named.not_paged,
            handoff.handoff_at,
            &named.next,
            moment,
        ),
        Line::NextOnCall => {
            if matches!(named.next, NextPerson::Nobody) {
                return MarkdownText::default();
            }
            let policy = if matches!(named.next, NextPerson::NotPaged(_)) {
                &policy.alone
            } else {
                &policy.with_schedule
            };
            chat_text::next_on_call(
                &named.next,
                policy,
                handoff.next_starts_at,
                &handoff.schedule_name,
                handoff.just_joined == Some(JustJoined::Next),
                moment,
            )
        }
        Line::NowOnCall | Line::NowOnCallThenNext | Line::StillOnCall => {
            let says = if line == Line::StillOnCall {
                chat_text::still_on_call(
                    &named.current,
                    &policy.with_schedule,
                    handoff.handoff_at,
                    moment,
                )
            } else {
                let next = if line == Line::NowOnCallThenNext {
                    named.next.clone()
                } else {
                    NextPerson::Nobody
                };
                chat_text::now_on_call(
                    &named.current,
                    &policy.with_schedule,
                    handoff.handoff_at,
                    &next,
                    handoff.just_joined == Some(JustJoined::OnCall),
                    moment,
                )
            };
            let Some(cover) = &handoff.without_cover else {
                return says;
            };
            let why = chat_text::why_not_covered(&named.current_by_name, cover, moment);
            FeedMarkdown::template(
                &["", " ", ""],
                &[MarkdownArg::Markdown(&says), MarkdownArg::Markdown(&why)],
            )
        }
    }
}

/// Tells `handoff` to the policy's feed, and to its channels behind whoever asks for it
/// (`OnCallHandoffPosts.post`).
pub async fn post(channels: &PolicyChannels, pool: &PgPool, handoff: &Handoff, now: DateTime<Utc>) {
    let Some(change) = handoff.change(now) else {
        return;
    };
    let link = channels.dashboard_url.add_route(&format!(
        "/{}/on-call-duty/policies/{}",
        handoff.project_id, handoff.policy_id
    ));
    let named_with =
        |schedule: Option<&str>| chat_text::policy(&handoff.policy_name, &link, schedule);
    let alone = named_with(None);
    let policy = PolicyNamed {
        with_schedule: if pages_other_schedules(pool, handoff).await {
            named_with(Some(&handoff.schedule_name))
        } else {
            alone.clone()
        },
        alone,
    };
    // Whom nothing pages is named by the name typed for them, wherever the line goes.
    let next = handoff.next_to_name();
    let not_paged = match handoff
        .current_user_id
        .filter(|_| !handoff.is_current_member)
    {
        Some(user_id) => channels.not_paged(handoff.project_id, user_id).await,
        None => NotPagedPerson::default(),
    };
    let next_not_paged = match next.filter(|_| !handoff.is_next_member) {
        Some(user_id) => Some(channels.not_paged(handoff.project_id, user_id).await),
        None => None,
    };
    let people = People {
        channels: channels.clone(),
        handoff: handoff.clone(),
        next,
        not_paged,
        next_not_paged,
    };
    write_feed_entry(&people, change, &policy).await;
    notices_on_their_way::start_in_turn(handoff.policy_id, async move {
        post_to_channels(&people, change, &policy, now).await;
    });
}

/// Whether the policy pages another schedule as well (`pagesOtherSchedules`): its lines then
/// name the one whose roster changed.
async fn pages_other_schedules(pool: &PgPool, handoff: &Handoff) -> bool {
    let others: Result<Option<i32>, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT 1 FROM "OnCallDutyPolicyEscalationRuleSchedule"
           WHERE "onCallDutyPolicyId" = $1 AND "onCallDutyPolicyScheduleId" <> $2
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(handoff.policy_id)
    .bind(handoff.schedule_id)
    .fetch_optional(pool)
    .await;
    match others {
        Ok(other) => other.is_some(),
        Err(error) => {
            tracing::error!(policy_id = %handoff.policy_id, %error, "Could not read whether an on-call policy pages other schedules");
            false
        }
    }
}

/// The people of a hand-off, to be named in each place it is told.
struct People {
    channels: PolicyChannels,
    handoff: Handoff,
    next: Option<Uuid>,
    not_paged: NotPagedPerson,
    next_not_paged: Option<NotPagedPerson>,
}

impl People {
    /// As `named` names each of them: whoever is on call, and whoever is next.
    fn named(&self, current: MarkdownText, next: MarkdownText) -> Named {
        Named {
            current_by_name: current.clone(),
            current,
            next: match (&self.next_not_paged, self.next) {
                (Some(not_paged), _) => NextPerson::NotPaged(not_paged.clone()),
                (None, Some(_)) => NextPerson::Paged(next),
                (None, None) => NextPerson::Nobody,
            },
            not_paged: self.not_paged.clone(),
        }
    }

    /// Whoever is on call and whoever is next, when they are paged: the ones named by name.
    fn paged(&self) -> (Option<Uuid>, Option<Uuid>) {
        (
            self.handoff
                .current_user_id
                .filter(|_| self.handoff.is_current_member),
            self.next.filter(|_| self.handoff.is_next_member),
        )
    }

    async fn name_in_feed(&self, user_id: Option<Uuid>) -> MarkdownText {
        match user_id {
            Some(user_id) => {
                self.channels
                    .name_in_feed(self.handoff.project_id, user_id)
                    .await
            }
            None => MarkdownText::default(),
        }
    }

    async fn person_in(
        &self,
        workspace: WorkspaceType,
        user_id: Option<Uuid>,
    ) -> (MarkdownText, Option<WorkspaceMention>) {
        match user_id {
            Some(user_id) => {
                self.channels
                    .person_in(workspace, self.handoff.project_id, user_id)
                    .await
            }
            None => (MarkdownText::default(), None),
        }
    }
}

/// The policy's feed entry (`writeFeedEntry`): the whole hand-off in one sentence, each person
/// a link in bold, each moment in the schedule's zone.
async fn write_feed_entry(people: &People, change: Change, policy: &PolicyNamed) {
    let handoff = &people.handoff;
    let line = match change {
        Change::NobodyOnCall => Line::NobodyOnCall,
        Change::NobodyPaged => Line::NobodyPaged,
        Change::OffHours => Line::OffHours,
        Change::NextOnCall => Line::NextOnCall,
        Change::NowOnCall => Line::NowOnCallThenNext,
        Change::StillOnCall => Line::StillOnCall,
    };
    let bold =
        |name: &MarkdownText| FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Markdown(name)]);
    let (current, next) = people.paged();
    let named = people.named(
        bold(&people.name_in_feed(current).await),
        bold(&people.name_in_feed(next).await),
    );
    let zone = handoff.schedule_timezone.as_deref().unwrap_or("UTC");
    let says = say(line, handoff, policy, &named, &|at| {
        let moment = dates_in_timezones(at, &[zone], true).join("");
        FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(&moment)])
    });
    if says.is_empty() {
        return;
    }
    let is_gap = matches!(change, Change::NobodyOnCall | Change::NobodyPaged);
    let is_gap_ahead = (change == Change::OffHours && handoff.gap_ahead().is_some())
        || (matches!(change, Change::NextOnCall | Change::OffHours)
            && handoff.next_user_id.is_some()
            && !handoff.is_next_member);
    let is_on_call = matches!(change, Change::NowOnCall | Change::StillOnCall);
    let color = if is_gap {
        RED_500
    } else if is_gap_ahead || (is_on_call && handoff.without_cover.is_some()) {
        YELLOW_500
    } else if change == Change::OffHours {
        GRAY_500
    } else {
        GREEN_500
    };
    let about = match change {
        Change::NowOnCall | Change::StillOnCall => handoff.current_user_id,
        Change::NextOnCall => handoff.next_user_id,
        _ => None,
    };
    create_feed_item(
        &people.channels.service,
        ON_CALL_DUTY_POLICY_FEED,
        FeedItem {
            record_id: handoff.policy_id.to_string(),
            project_id: handoff.project_id.to_string(),
            event_type: if is_gap {
                "CoverageGapStarted"
            } else {
                "RosterHandoff"
            }
            .to_string(),
            feed_info_in_markdown: says.into_string(),
            display_color: Some(color.to_string()),
            user_id: about.map(|user_id| user_id.to_string()),
            ..FeedItem::default()
        },
    )
    .await;
}

/// One workspace's people, and whoever is on call mentioned there.
struct Audience {
    workspace: WorkspaceType,
    named: Named,
    mention: Option<WorkspaceMention>,
}

/// The policy's channels (`postToChannels`): each hears the hand-off once, in the words its
/// rules chose, each person by their account there and each moment in its readers' zones.
async fn post_to_channels(
    people: &People,
    change: Change,
    policy: &PolicyNamed,
    now: DateTime<Utc>,
) {
    let handoff = &people.handoff;
    let project_id = handoff.project_id.to_string();
    let workspaces = people
        .channels
        .workspaces
        .connected_workspaces(&project_id)
        .await;
    if workspaces.is_empty() {
        return;
    }
    let (current, next) = people.paged();
    let mut audiences = Vec::with_capacity(workspaces.len());
    for workspace in workspaces {
        let (current_named, mention) = people.person_in(workspace, current).await;
        let (next_named, _) = people.person_in(workspace, next).await;
        audiences.push(Audience {
            workspace,
            named: people.named(current_named, next_named),
            mention,
        });
    }
    let in_feed = people.named(
        people.name_in_feed(current).await,
        people.name_in_feed(next).await,
    );
    let zone = handoff.schedule_timezone.as_deref();
    let record = WorkspaceRecord::new(
        project_id,
        WorkspaceEventType::OnCallDutyPolicy,
        handoff.policy_id.to_string(),
    );

    for post in handoff.posts(change) {
        let words = |workspace: Option<WorkspaceType>, named: &Named| {
            with_moments_in(workspace, zone, now, |moment| {
                say(post.line, handoff, policy, named, moment)
            })
        };
        let anywhere = words(None, &in_feed);
        if anywhere.is_empty() {
            continue;
        }
        let mut message = WorkspaceMessage::new(record.clone(), anywhere.into_string());
        message.update_kinds = Some(vec![post.wanted]);
        message.also_wanted_update_kinds = post.also_wanted.map(|kind| vec![kind]);
        message.not_wanted_update_kinds = post.not_wanted.map(|kind| vec![kind]);
        message.markdown_by_workspace_type = audiences
            .iter()
            .map(|audience| {
                let line = words(Some(audience.workspace), &audience.named);
                (audience.workspace, line.into_string())
            })
            .collect();

        // The line where a rule mentions who comes on call, then the line everywhere else.
        let mut mentioning = message.clone();
        if matches!(
            post.line,
            Line::NowOnCall | Line::NowOnCallThenNext | Line::StillOnCall
        ) {
            for audience in &audiences {
                let Some(mention) = &audience.mention else {
                    continue;
                };
                let named = Named {
                    current: FeedMarkdown::template(&[mention.text.as_str()], &[]),
                    ..audience.named.clone()
                };
                let line = words(Some(audience.workspace), &named).into_string();
                for (workspace, says) in &mut mentioning.markdown_by_workspace_type {
                    if *workspace == audience.workspace {
                        says.clone_from(&line);
                    }
                }
                mentioning
                    .mentions_by_workspace_type
                    .push((audience.workspace, vec![mention.clone()]));
            }
        }
        if !mentioning.mentions_by_workspace_type.is_empty() {
            mentioning.mentioning = Some(true);
            people.channels.workspaces.post_message(&mentioning).await;
            message.mentioning = Some(false);
        }
        people.channels.workspaces.post_message(&message).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy_runs::chat_text::NotPagedBecause;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 17, 9, 0, 0)
            .single()
            .unwrap_or_default()
    }

    fn id(n: u128) -> Option<Uuid> {
        Some(Uuid::from_u128(n))
    }

    /// Ana (1) hands off to Bob (2), and Cy (3) is next after him.
    fn handoff() -> Handoff {
        Handoff {
            project_id: Uuid::nil(),
            policy_id: Uuid::nil(),
            policy_name: "Payments".to_string(),
            schedule_id: Uuid::nil(),
            schedule_name: "Primary".to_string(),
            schedule_timezone: None,
            previous_user_id: id(1),
            previous_next_user_id: id(2),
            was_covered_after_off_hours: false,
            current_user_id: id(2),
            handoff_at: Some(now() + Duration::hours(8)),
            next_user_id: id(3),
            next_starts_at: Some(now() + Duration::hours(8)),
            is_current_member: true,
            is_next_member: true,
            off_hours_until: None,
            just_joined: None,
            without_cover: None,
        }
    }

    /// The same, with somebody whom nothing pages to cover for whoever is on call. It `is_news`
    /// unless somebody was told before.
    fn without_cover(is_news: bool, handoff: Handoff) -> Handoff {
        Handoff {
            without_cover: Some(AbsentCover {
                name: "Ivy".to_string(),
                because: NotPagedBecause::NotJoinedYet,
                until: now() + Duration::hours(2),
                is_news,
            }),
            ..handoff
        }
    }

    #[test]
    fn whoever_stays_on_call_without_their_cover_is_told_of_once() {
        use WorkspaceUpdateKind::{OnCallNext, OnCallNow};
        // Bob is on call and Cy is next, as before.
        let same = Handoff {
            previous_user_id: id(2),
            previous_next_user_id: id(3),
            ..handoff()
        };
        let news = without_cover(true, same.clone());
        assert_eq!(news.change(now()), Some(Change::StillOnCall));
        assert_eq!(
            news.posts(Change::StillOnCall),
            [Post::new(Line::StillOnCall, OnCallNow)]
        );
        assert_eq!(without_cover(false, same.clone()).change(now()), None);
        // Nothing pages Bob either: the gap was told as his shift began.
        let nobody = Handoff {
            is_current_member: false,
            ..news.clone()
        };
        assert_eq!(nobody.change(now()), None);
        // Somebody else is next from now on, too.
        let another = Handoff {
            next_user_id: id(4),
            ..news
        };
        assert_eq!(
            another.posts(Change::StillOnCall),
            [
                Post::new(Line::StillOnCall, OnCallNow),
                Post::new(Line::NextOnCall, OnCallNext)
            ]
        );
        // A shift that begins says so as well, whether it is news or not.
        for is_news in [true, false] {
            let begins = without_cover(is_news, handoff());
            assert_eq!(begins.change(now()), Some(Change::NowOnCall));
        }
    }

    /// Where a line mentions whoever is on call, it does so once.
    #[test]
    fn a_line_of_a_shift_says_who_was_to_cover_and_mentions_nobody_twice() {
        let plain = |text: &str| FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(text)]);
        let policy = PolicyNamed {
            with_schedule: plain("Payments"),
            alone: plain("Payments"),
        };
        let named = Named {
            current: plain("<@U1>"),
            current_by_name: plain("Bob"),
            next: NextPerson::Paged(plain("Cy")),
            not_paged: NotPagedPerson::default(),
        };
        let clock = |at: DateTime<Utc>| plain(&at.format("%H:%M").to_string());
        let says = |line: Line, handoff: &Handoff| {
            say(line, handoff, &policy, &named, &clock).into_string()
        };
        let mentioned = named.current.as_str();
        let why = " **Ivy** was to cover for Bob until 11:00, but hasn't joined the project yet.";
        let absent = without_cover(true, handoff());
        for (line, expected) in [
            (
                Line::StillOnCall,
                " is still on call for Payments until 17:00.",
            ),
            (Line::NowOnCall, " is now on call for Payments until 17:00."),
            (
                Line::NowOnCallThenNext,
                " is now on call for Payments until 17:00, then Cy.",
            ),
        ] {
            assert_eq!(
                says(line, &absent),
                format!("📞 {mentioned}{expected}{why}")
            );
            assert_eq!(says(line, &handoff()), format!("📞 {mentioned}{expected}"));
        }
        // Who is next is another matter.
        assert!(!says(Line::NextOnCall, &absent).contains("Ivy"));
    }

    #[test]
    fn a_roster_change_is_one_thing_to_a_policy() {
        let change = |handoff: Handoff| handoff.change(now());
        assert_eq!(change(handoff()), Some(Change::NowOnCall));
        assert_eq!(
            change(Handoff {
                is_current_member: false,
                ..handoff()
            }),
            Some(Change::NobodyPaged)
        );
        let nobody = Handoff {
            current_user_id: None,
            ..handoff()
        };
        assert_eq!(change(nobody.clone()), Some(Change::NobodyOnCall));
        assert_eq!(
            change(Handoff {
                off_hours_until: Some(now() + Duration::hours(1)),
                ..nobody
            }),
            Some(Change::OffHours)
        );
        // The same person on call: only a new next one is told.
        let same = Handoff {
            previous_user_id: id(2),
            ..handoff()
        };
        assert_eq!(change(same.clone()), Some(Change::NextOnCall));
        assert_eq!(
            change(Handoff {
                previous_next_user_id: id(3),
                ..same.clone()
            }),
            None
        );
        // Nor the person on call as their own next.
        assert_eq!(
            change(Handoff {
                next_user_id: id(2),
                ..same
            }),
            None
        );
    }

    /// Nobody is on call in the off hours, and Cy (3) was to be as they end in an hour.
    fn off_hours() -> Handoff {
        let opening = now() + Duration::hours(1);
        Handoff {
            previous_user_id: None,
            previous_next_user_id: id(3),
            current_user_id: None,
            handoff_at: None,
            next_starts_at: Some(opening + Duration::seconds(1)),
            off_hours_until: Some(opening),
            was_covered_after_off_hours: true,
            ..handoff()
        }
    }

    #[test]
    fn a_gap_at_the_end_of_the_off_hours_is_told_once_it_is_known() {
        let change = |handoff: &Handoff| handoff.change(now());
        assert_eq!(change(&off_hours()), None);
        // Cy goes away for the day: nobody is on call as the hours begin.
        let gap = Handoff {
            next_starts_at: Some(now() + Duration::hours(25)),
            ..off_hours()
        };
        assert_eq!(change(&gap), Some(Change::OffHours));
        assert_eq!(gap.posts(Change::OffHours).len(), 1);
        // It was known already.
        assert_eq!(
            change(&Handoff {
                was_covered_after_off_hours: false,
                ..gap.clone()
            }),
            None
        );
        // Everybody goes away: no later shift.
        let nobody_left = Handoff {
            next_user_id: None,
            next_starts_at: None,
            ..off_hours()
        };
        assert_eq!(change(&nobody_left), Some(Change::OffHours));
        // Somebody else is next then: a channel told only who is next hears that.
        let another = Handoff {
            next_user_id: id(4),
            ..gap
        };
        assert_eq!(change(&another), Some(Change::OffHours));
        let lines: Vec<_> = another
            .posts(Change::OffHours)
            .into_iter()
            .map(|post| (post.line, post.wanted, post.not_wanted))
            .collect();
        assert_eq!(
            lines,
            [
                (Line::OffHours, WorkspaceUpdateKind::NobodyOnCall, None),
                (
                    Line::NextOnCall,
                    WorkspaceUpdateKind::OnCallNext,
                    Some(WorkspaceUpdateKind::NobodyOnCall)
                ),
            ]
        );
        // Cy is there after all: no news for the policy.
        let there = Handoff {
            was_covered_after_off_hours: false,
            ..off_hours()
        };
        assert_eq!(change(&there), None);
    }

    #[test]
    fn whoever_joined_during_a_shift_is_told_of_while_they_are_a_member() {
        // Bob is on call and Cy is next, as before.
        let same = |just_joined| Handoff {
            previous_user_id: id(2),
            previous_next_user_id: id(3),
            just_joined: Some(just_joined),
            ..handoff()
        };
        let on_call = same(JustJoined::OnCall);
        assert_eq!(on_call.change(now()), Some(Change::NowOnCall));
        assert_eq!(on_call.posts(Change::NowOnCall).len(), 2);
        assert_eq!(
            same(JustJoined::Next).change(now()),
            Some(Change::NextOnCall)
        );
        for (just_joined, is_current_member, is_next_member) in [
            (JustJoined::OnCall, false, true),
            (JustJoined::Next, true, false),
        ] {
            let left_again = Handoff {
                is_current_member,
                is_next_member,
                ..same(just_joined)
            };
            assert_eq!(left_again.change(now()), None);
        }
    }

    #[test]
    fn a_channel_hears_a_hand_off_once_in_the_words_its_rules_chose() {
        use WorkspaceUpdateKind::{OnCallNext, OnCallNow};
        let lines = |handoff: Handoff| {
            handoff
                .posts(Change::NowOnCall)
                .into_iter()
                .map(|post| (post.line, post.wanted, post.also_wanted, post.not_wanted))
                .collect::<Vec<_>>()
        };
        let both = (Line::NowOnCallThenNext, OnCallNow, Some(OnCallNext), None);
        let now_only = (Line::NowOnCall, OnCallNow, None, Some(OnCallNext));
        let next_only = (Line::NextOnCall, OnCallNext, None, Some(OnCallNow));
        assert_eq!(lines(handoff()), vec![both, now_only, next_only]);
        // Who is next did not change: a channel told only that hears nothing.
        assert_eq!(
            lines(Handoff {
                previous_next_user_id: id(3),
                ..handoff()
            }),
            vec![both, now_only]
        );
        assert_eq!(
            lines(Handoff {
                next_user_id: None,
                ..handoff()
            }),
            vec![(Line::NowOnCall, OnCallNow, None, None)]
        );
    }

    #[test]
    fn say_formats_nobody_on_call_off_hours_and_nobody_paged_lines() {
        let plain = |s: &str| FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(s)]);
        let h = Handoff {
            off_hours_until: Some(now() + Duration::hours(2)),
            ..handoff()
        };
        let policy = PolicyNamed {
            with_schedule: plain("Primary (Core)"),
            alone: plain("Primary"),
        };
        let named = Named {
            current: plain("Alice"),
            current_by_name: plain("Alice"),
            next: NextPerson::Paged(plain("Bob")),
            not_paged: NotPagedPerson {
                name: plain("Carol"),
                because: NotPagedBecause::NotJoinedYet,
            },
        };
        let moment = |_dt: DateTime<Utc>| {
            FeedMarkdown::template(&["", ""], &[MarkdownArg::Text("10:00 UTC")])
        };
        assert!(!say(Line::NowOnCall, &h, &policy, &named, &moment).is_empty());
        assert!(!say(Line::NowOnCallThenNext, &h, &policy, &named, &moment).is_empty());
        assert!(!say(Line::NextOnCall, &h, &policy, &named, &moment).is_empty());
        assert!(!say(Line::NobodyOnCall, &h, &policy, &named, &moment).is_empty());
        assert!(!say(Line::OffHours, &h, &policy, &named, &moment).is_empty());
        assert!(!say(Line::NobodyPaged, &h, &policy, &named, &moment).is_empty());
        assert_eq!(
            h.posts(Change::NobodyOnCall).len()
                + h.posts(Change::OffHours).len()
                + h.posts(Change::NobodyPaged).len(),
            3
        );
    }
}
