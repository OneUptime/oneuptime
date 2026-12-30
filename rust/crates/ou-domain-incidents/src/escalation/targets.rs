//! Who a level of a policy, or a direct page, pages, and who it does not and why
//! (`OnCallDutyPolicyEscalationRuleService.pageTargets`).
//!
//! What a page names - teams, people, on-call schedules - is resolved first and paged after, so
//! whether each of them is a member of the project is read once for the whole page. Each target
//! comes to one step, in the order it is paged: somebody to page, with whatever brought the page
//! to them, or a line of the run that says why nobody is.

use super::*;
use crate::paging_feed::text::{ALREADY_PAGED_TIMELINE_MESSAGE, PASSED_ON_SKIP_MESSAGE};
use crate::schedule_math::{off_hours_until, NextInRotation, ScheduleEvent, UserOverrideUtil};
use crate::state::{HolidayCalendarRecord, TeamRecord};
use std::collections::HashMap;

/// The line of a team that nobody has joined
/// (`ON_CALL_DIRECT_PAGE_EMPTY_TEAM_TIMELINE_MESSAGE`).
pub(crate) const EMPTY_TEAM_LINE: &str = "Skipped because this team has no members.";

/// The line of a schedule with nobody on call now (`NOBODY_ON_CALL_IN_SCHEDULE_TIMELINE_MESSAGE`).
pub(crate) const NOBODY_ON_CALL_IN_SCHEDULE_LINE: &str =
    "Skipped because no active users are found in this schedule.";

/// The line of a schedule whose on-call person has nobody after them
/// (`NOBODY_NEXT_IN_ROTATION_TIMELINE_MESSAGE`).
pub(crate) const NOBODY_NEXT_IN_ROTATION_LINE: &str =
    "Skipped because nobody is next in this schedule's rotation: it has nobody else in it, or everybody else in it is away.";

/// The line of somebody who is not a member of the project now
/// (`NOT_A_PROJECT_MEMBER_TIMELINE_MESSAGE`).
pub(crate) const NOT_A_PROJECT_MEMBER_LINE: &str =
    "Skipped because this user is not a member of the project.";

/// What a page names, by kind. It pages them in this order.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct NamedTargets<'a> {
    /// People paged before everybody else: whoever acknowledged a record that is paged again.
    pub(super) first_user_ids: &'a [String],
    /// Teams: each of their accepted members.
    pub(super) team_ids: &'a [String],
    /// People.
    pub(super) user_ids: &'a [String],
    /// On-call schedules: whoever is on call in each now.
    pub(super) schedule_ids: &'a [String],
    /// On-call schedules: whoever comes after them in the rotation.
    pub(super) next_in_rotation_schedule_ids: &'a [String],
}

impl<'a> NamedTargets<'a> {
    /// What a level names, after `first_user_ids`.
    pub(super) fn of_level(rule: &'a EscalationRuleRecord, first_user_ids: &'a [String]) -> Self {
        Self {
            first_user_ids,
            team_ids: &rule.team_ids,
            user_ids: &rule.user_ids,
            schedule_ids: &rule.schedule_ids,
            next_in_rotation_schedule_ids: &rule.next_in_rotation_schedule_ids,
        }
    }

    /// Whether it names nobody at all (`getOnCallEmptyLevelTimelineMessage`'s `namesAnybody`).
    pub(super) fn is_empty(&self) -> bool {
        self.first_user_ids.is_empty()
            && self.team_ids.is_empty()
            && self.user_ids.is_empty()
            && self.schedule_ids.is_empty()
            && self.next_in_rotation_schedule_ids.is_empty()
    }
}

/// What brought a page to somebody: the team or the schedule that names them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub(crate) struct PagedThrough {
    /// The team they are a member of.
    pub(crate) team_id: Option<String>,
    /// The schedule they are on call in, or next in.
    pub(crate) schedule_id: Option<String>,
    /// Paged as the next person in the schedule's rotation, not as the one on call.
    pub(crate) is_next_in_rotation: bool,
}

/// Somebody a page pages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TargetPerson {
    /// Who is paged.
    pub(crate) user_id: String,
    /// Whom they cover, when a user override sent the page to them.
    pub(crate) covering_for_user_id: Option<String>,
    /// What brought the page to them.
    pub(crate) through: PagedThrough,
}

/// Why nobody is paged for a target (`OnCallNotPagedReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SkipReason {
    /// They are away until then, and nobody is named to cover for them.
    Away(DateTime<Utc>),
    /// They left the project, or have not joined it.
    NotAProjectMember,
    /// Nobody is on call in the schedule.
    NobodyOnCall,
    /// Somebody is on call in the schedule, and nobody comes after them.
    NobodyNextInRotation,
    /// Nobody has joined the team.
    EmptyTeam,
    /// They escalated the run's page.
    PassedOn,
    /// Another target of the page names them too.
    NamedAlready,
}

impl SkipReason {
    /// What the run's line says.
    pub(super) fn line(self) -> String {
        match self {
            Self::Away(until) => away_line(until),
            Self::NotAProjectMember => NOT_A_PROJECT_MEMBER_LINE.to_string(),
            Self::NobodyOnCall => NOBODY_ON_CALL_IN_SCHEDULE_LINE.to_string(),
            Self::NobodyNextInRotation => NOBODY_NEXT_IN_ROTATION_LINE.to_string(),
            Self::EmptyTeam => EMPTY_TEAM_LINE.to_string(),
            Self::PassedOn => PASSED_ON_SKIP_MESSAGE.to_string(),
            Self::NamedAlready => ALREADY_PAGED_TIMELINE_MESSAGE.to_string(),
        }
    }
}

/// A target nobody is paged for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SkippedTarget {
    /// Why.
    pub(super) reason: SkipReason,
    /// The person, when it is one.
    pub(super) user_id: Option<String>,
    /// Whom they were to cover.
    pub(super) covering_for_user_id: Option<String>,
    /// The team or schedule it is, or that names the person.
    pub(super) through: PagedThrough,
}

/// What a page does about one of its targets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TargetStep {
    /// Pages somebody.
    Page(TargetPerson),
    /// Pages nobody, and says why.
    Skip(SkippedTarget),
}

/// One of a page's targets, as it is now.
#[derive(Debug, Clone)]
enum Target {
    Person {
        /// Whom the target names.
        original_user_id: String,
        /// Who is paged for them: they, or whoever covers for them.
        recipient_user_id: String,
        /// Away with nobody to cover, until then.
        away_until: Option<DateTime<Utc>>,
        /// Whether `recipient_user_id` took `original_user_id`'s turn because `original_user_id`
        /// is away under a skip override (no named substitute). `covering_for_user_id` still
        /// names `original_user_id` (#21651), while an unaccepted stand-in does not fall back to
        /// paging the person who is away.
        is_skip_cover: bool,
        through: PagedThrough,
    },
    /// A team or a schedule with nobody.
    Nobody {
        reason: SkipReason,
        through: PagedThrough,
    },
}

/// A page's targets, as they are now.
#[derive(Debug, Default)]
pub(super) struct ResolvedTargets {
    targets: Vec<Target>,
    /// Which of the people they name are members of the project; none when it could not be read.
    members: Option<HashSet<String>>,
    /// Of the page's schedules that are in their off hours, the one whose on-call hours begin
    /// first.
    pub(super) off_hours: Option<OffHours>,
}

/// A schedule in its off hours: nobody is meant to be on call in it now.
#[derive(Debug)]
pub(super) struct OffHours {
    pub(super) schedule_name: String,
    /// Until its on-call hours begin.
    pub(super) hold: PagingHold,
}

impl OffHours {
    /// Of two, the one whose on-call hours begin first.
    fn earlier(self, other: Self) -> Self {
        if other.hold.until < self.hold.until {
            other
        } else {
            self
        }
    }
}

impl ResolvedTargets {
    /// What the page does about each target, in the order it names them. `passed_on` escalated
    /// the run's page and are not paged again; nobody is paged twice.
    ///
    /// A cover who is not a member of the project is passed over, and the person they cover for
    /// is paged themselves, rather than nobody.
    pub(super) fn into_steps(self, passed_on: &HashSet<String>) -> Vec<TargetStep> {
        let members = self.members;
        let is_member = |user_id: &str| {
            members
                .as_ref()
                .is_none_or(|members| members.contains(user_id))
        };
        let mut named: HashSet<String> = HashSet::new();
        let mut steps = Vec::with_capacity(self.targets.len());
        for target in self.targets {
            let skip = |reason, user_id: &str, through: &PagedThrough| {
                TargetStep::Skip(SkippedTarget {
                    reason,
                    user_id: Some(user_id.to_string()),
                    covering_for_user_id: None,
                    through: through.clone(),
                })
            };
            let (original_user_id, recipient_user_id, away_until, is_skip_cover, through) =
                match target {
                    Target::Person {
                        original_user_id,
                        recipient_user_id,
                        away_until,
                        is_skip_cover,
                        through,
                    } => (
                        original_user_id,
                        recipient_user_id,
                        away_until,
                        is_skip_cover,
                        through,
                    ),
                    Target::Nobody { reason, through } => {
                        steps.push(TargetStep::Skip(SkippedTarget {
                            reason,
                            user_id: None,
                            covering_for_user_id: None,
                            through,
                        }));
                        continue;
                    }
                };
            if let Some(until) = away_until {
                steps.push(skip(SkipReason::Away(until), &original_user_id, &through));
                continue;
            }

            let mut user_id = recipient_user_id;
            let mut covering_for_user_id =
                (user_id != original_user_id).then_some(original_user_id);
            if !is_member(&user_id) {
                steps.push(TargetStep::Skip(SkippedTarget {
                    reason: SkipReason::NotAProjectMember,
                    user_id: Some(user_id),
                    covering_for_user_id: covering_for_user_id.clone(),
                    through: through.clone(),
                }));
                if is_skip_cover {
                    continue;
                }
                match covering_for_user_id.take() {
                    Some(covered) if is_member(&covered) => user_id = covered,
                    _ => continue,
                }
            }

            let is_named_first = named.insert(user_id.clone());
            if passed_on.contains(&user_id) {
                if is_named_first {
                    steps.push(skip(SkipReason::PassedOn, &user_id, &through));
                }
            } else if is_named_first {
                steps.push(TargetStep::Page(TargetPerson {
                    user_id,
                    covering_for_user_id,
                    through,
                }));
            } else {
                steps.push(skip(SkipReason::NamedAlready, &user_id, &through));
            }
        }
        steps
    }

    /// What brings the page to `user_id`, each way once: also the targets that name them after
    /// the one they are paged for.
    fn ways_to(self, user_id: &str) -> Vec<PagedThrough> {
        let mut ways: Vec<PagedThrough> = Vec::new();
        for step in self.into_steps(&HashSet::new()) {
            let through = match step {
                TargetStep::Page(person) if person.user_id == user_id => person.through,
                TargetStep::Skip(skipped)
                    if skipped.reason == SkipReason::NamedAlready
                        && skipped.user_id.as_deref() == Some(user_id) =>
                {
                    skipped.through
                }
                _ => continue,
            };
            if !ways.contains(&through) {
                ways.push(through);
            }
        }
        ways
    }
}

/// A schedule of a page, read once: its on-call person and the next in its rotation are worked
/// out from the same layers.
struct ReadSchedule {
    schedule: OnCallScheduleRecord,
    layers: Vec<LayerInput>,
}

impl EscalationEngine {
    /// Who the targets `named` come to at `now`. The project's global overrides decide who
    /// covers for whom, those of `policy_id`, and, for the turns of a schedule, those of that
    /// schedule; a page with no policy knows no policy's. A schedule applies them itself, so a
    /// cover's own override is never followed.
    pub(super) async fn resolve_targets(
        &self,
        project_id: &str,
        policy_id: Option<&str>,
        named: NamedTargets<'_>,
        overrides: &[UserOverrideRecord],
        now: DateTime<Utc>,
    ) -> Result<ResolvedTargets, DomainError> {
        let mut resolved = ResolvedTargets::default();
        let person = |user_id: &str, team_id: Option<&str>| {
            named_person(user_id, team_id, policy_id, overrides, now)
        };
        for user_id in named.first_user_ids {
            resolved.targets.push(person(user_id, None));
        }
        for team_id in named.team_ids {
            let members = self
                .oncall_store
                .get_team(team_id)
                .await?
                .filter(|team| team.project_id.eq_ignore_ascii_case(project_id))
                .map(|team| team.member_user_ids)
                .unwrap_or_default();
            if members.is_empty() {
                resolved.targets.push(Target::Nobody {
                    reason: SkipReason::EmptyTeam,
                    through: PagedThrough {
                        team_id: Some(team_id.to_lowercase()),
                        ..PagedThrough::default()
                    },
                });
            }
            for member in &members {
                resolved.targets.push(person(member, Some(team_id)));
            }
        }
        for user_id in named.user_ids {
            resolved.targets.push(person(user_id, None));
        }

        let schedules = self.read_schedules(project_id, named).await?;
        let on_call = named.schedule_ids.iter().map(|id| (id, false));
        let next = named
            .next_in_rotation_schedule_ids
            .iter()
            .map(|id| (id, true));
        for (schedule_id, is_next_in_rotation) in on_call.chain(next) {
            let schedule_id = schedule_id.to_lowercase();
            let read = schedules.get(&schedule_id);
            let through = PagedThrough {
                team_id: None,
                schedule_id: Some(schedule_id),
                is_next_in_rotation,
            };
            let target = person_of_schedule(read, through, policy_id, overrides, now);
            if let (Target::Nobody { reason, .. }, Some(read)) = (&target, read) {
                if *reason == SkipReason::NobodyOnCall {
                    let off_hours =
                        off_hours_until(read.schedule.covers_only_active_hours, &read.layers, now)
                            .map(|until| OffHours {
                                schedule_name: read.schedule.name.clone(),
                                hold: PagingHold {
                                    until,
                                    waits_for: WaitsFor::OnCallHours,
                                    timezone: read.schedule.timezone.clone(),
                                },
                            });
                    resolved.off_hours = resolved
                        .off_hours
                        .into_iter()
                        .chain(off_hours)
                        .reduce(OffHours::earlier);
                }
            }
            resolved.targets.push(target);
        }
        resolved.members = self.members_among(project_id, &resolved.targets).await;
        Ok(resolved)
    }

    /// Of the schedules that `rules`, the levels of `policy`, page, the one in its off hours whose
    /// on-call hours begin first (`OnCallPolicyOffHours.getFirstToBegin`).
    pub(super) async fn first_off_hours(
        &self,
        policy: &OnCallPolicyRecord,
        rules: &[EscalationRuleRecord],
        overrides: &[UserOverrideRecord],
        now: DateTime<Utc>,
    ) -> Result<Option<OffHours>, DomainError> {
        let mut first: Option<OffHours> = None;
        for rule in rules {
            let schedules = NamedTargets {
                schedule_ids: &rule.schedule_ids,
                next_in_rotation_schedule_ids: &rule.next_in_rotation_schedule_ids,
                ..NamedTargets::default()
            };
            let level = self
                .resolve_targets(
                    &policy.project_id,
                    Some(&policy.id),
                    schedules,
                    overrides,
                    now,
                )
                .await?;
            first = first
                .into_iter()
                .chain(level.off_hours)
                .reduce(OffHours::earlier);
        }
        Ok(first)
    }

    /// The project's schedules among those a page names, by id.
    async fn read_schedules(
        &self,
        project_id: &str,
        named: NamedTargets<'_>,
    ) -> Result<HashMap<String, ReadSchedule>, DomainError> {
        let mut read = HashMap::new();
        for schedule_id in named
            .schedule_ids
            .iter()
            .chain(named.next_in_rotation_schedule_ids)
        {
            let schedule_id = schedule_id.to_lowercase();
            if read.contains_key(&schedule_id) {
                continue;
            }
            let schedule = self
                .oncall_store
                .get_schedule(&schedule_id)
                .await?
                .filter(|schedule| schedule.project_id.eq_ignore_ascii_case(project_id));
            if let Some(schedule) = schedule {
                let layers = self.build_layer_inputs(&schedule).await?;
                read.insert(schedule_id, ReadSchedule { schedule, layers });
            }
        }
        Ok(read)
    }

    /// Who of `targets`, and of those they cover for, is a member of the project now. None when
    /// it could not be read: the page goes out without the check rather than to nobody.
    async fn members_among(&self, project_id: &str, targets: &[Target]) -> Option<HashSet<String>> {
        let mut people: Vec<String> = targets
            .iter()
            .filter_map(|target| match target {
                Target::Person {
                    original_user_id,
                    recipient_user_id,
                    ..
                } => Some([original_user_id.clone(), recipient_user_id.clone()]),
                Target::Nobody { .. } => None,
            })
            .flatten()
            .collect();
        people.sort();
        people.dedup();
        if people.is_empty() {
            return None;
        }
        match self
            .oncall_store
            .find_accepted_project_member_ids(project_id, &people)
            .await
        {
            Ok(members) => members,
            Err(err) => {
                tracing::error!(
                    project_id = %project_id,
                    error = %err,
                    "Could not read who is a member of the project; paging without that check."
                );
                None
            }
        }
    }

    /// How `user_id` is on duty for every escalation rule of every active policy in `project_id`
    /// at `now`, computed from preloaded project data with at most one project-membership lookup
    /// and memoized per-schedule rotation evaluation (#21650).
    ///
    /// Returns `(policy_index, rule_index, ways)` for each rule where `user_id` is currently on
    /// duty, in policy and rule order.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn project_on_duty_ways(
        &self,
        project_id: &str,
        policies: &[OnCallPolicyRecord],
        rules_by_policy: &HashMap<String, Vec<EscalationRuleRecord>>,
        teams: &HashMap<String, TeamRecord>,
        schedules: &HashMap<String, OnCallScheduleRecord>,
        calendars: &HashMap<String, HolidayCalendarRecord>,
        overrides: &[UserOverrideRecord],
        user_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<(usize, usize, Vec<PagedThrough>)>, DomainError> {
        let user_lower = user_id.to_lowercase();
        let policies_with_overrides: HashSet<String> = overrides
            .iter()
            .filter(|ov| ov.ends_at > ov.starts_at && ov.starts_at <= now && now < ov.ends_at)
            .filter_map(|ov| ov.on_call_duty_policy_id.as_deref().map(str::to_lowercase))
            .collect();

        // Build LayerInputs once per distinct schedule referenced by any active rule.
        let mut layers_by_schedule: HashMap<String, Vec<LayerInput>> = HashMap::new();
        // Memoize `ScheduleResolution::current_on_call` per `(schedule_id, effective_policy_id)`
        // where `effective_policy_id` is `None` unless the policy has an active policy-scoped
        // override, so 60 policies sharing 3 schedules evaluate each schedule once.
        let mut on_call_by_schedule: HashMap<(String, Option<String>), Option<ScheduleEvent>> =
            HashMap::new();

        let mut per_rule: Vec<(usize, usize, Vec<Target>)> = Vec::new();
        let mut candidate_people: Vec<String> = Vec::new();

        for (pol_idx, pol) in policies.iter().enumerate() {
            let pol_key = pol.id.to_lowercase();
            let Some(rules) = rules_by_policy.get(&pol_key) else {
                continue;
            };
            let policy_override_key = policies_with_overrides
                .contains(&pol_key)
                .then(|| pol_key.clone());

            for (rule_idx, rule) in rules.iter().enumerate() {
                let mut targets: Vec<Target> = Vec::new();
                for team_id in &rule.team_ids {
                    let team_key = team_id.to_lowercase();
                    let members = teams
                        .get(&team_key)
                        .filter(|team| team.project_id.eq_ignore_ascii_case(project_id))
                        .map(|team| team.member_user_ids.as_slice())
                        .unwrap_or_default();
                    if members.is_empty() {
                        targets.push(Target::Nobody {
                            reason: SkipReason::EmptyTeam,
                            through: PagedThrough {
                                team_id: Some(team_key),
                                ..PagedThrough::default()
                            },
                        });
                    }
                    for member in members {
                        targets.push(named_person(
                            member,
                            Some(team_id),
                            Some(&pol.id),
                            overrides,
                            now,
                        ));
                    }
                }
                for uid in &rule.user_ids {
                    targets.push(named_person(uid, None, Some(&pol.id), overrides, now));
                }
                for schedule_id in &rule.schedule_ids {
                    let sched_key = schedule_id.to_lowercase();
                    let through = PagedThrough {
                        team_id: None,
                        schedule_id: Some(sched_key.clone()),
                        is_next_in_rotation: false,
                    };
                    let eval_key = (sched_key.clone(), policy_override_key.clone());
                    let slice = if let Some(cached) = on_call_by_schedule.get(&eval_key) {
                        cached.clone()
                    } else {
                        let computed = if let Some(sched) = schedules
                            .get(&sched_key)
                            .filter(|s| s.project_id.eq_ignore_ascii_case(project_id))
                        {
                            let layers = layers_by_schedule
                                .entry(sched_key.clone())
                                .or_insert_with(|| {
                                    crate::escalation::schedule_layer_inputs_with_calendars(
                                        sched, calendars,
                                    )
                                });
                            let context = OverrideContext::in_schedule(&sched_key)
                                .for_policy(policy_override_key.as_deref());
                            ScheduleResolution::current_on_call(layers, overrides, context, now)
                        } else {
                            None
                        };
                        on_call_by_schedule.insert(eval_key, computed.clone());
                        computed
                    };
                    let target = match slice {
                        Some(slice) => {
                            let recipient_user_id = slice.user_id.to_lowercase();
                            let is_skip_cover = slice
                                .override_meta
                                .as_ref()
                                .is_some_and(|meta| meta.is_skip);
                            let covered = slice
                                .override_meta
                                .map(|meta| meta.original_user_id.to_lowercase());
                            Target::Person {
                                original_user_id: covered
                                    .unwrap_or_else(|| recipient_user_id.clone()),
                                recipient_user_id,
                                away_until: None,
                                is_skip_cover,
                                through,
                            }
                        }
                        None => Target::Nobody {
                            reason: SkipReason::NobodyOnCall,
                            through,
                        },
                    };
                    targets.push(target);
                }

                // Only include rules where `user_lower` could possibly be a target (either directly
                // or via fallback from an unaccepted cover) before checking project membership.
                let touches_user = targets.iter().any(|target| match target {
                    Target::Person {
                        original_user_id,
                        recipient_user_id,
                        ..
                    } => recipient_user_id == &user_lower || original_user_id == &user_lower,
                    Target::Nobody { .. } => false,
                });
                if !touches_user {
                    continue;
                }
                for target in &targets {
                    if let Target::Person {
                        original_user_id,
                        recipient_user_id,
                        ..
                    } = target
                    {
                        candidate_people.push(original_user_id.clone());
                        candidate_people.push(recipient_user_id.clone());
                    }
                }
                per_rule.push((pol_idx, rule_idx, targets));
            }
        }

        if per_rule.is_empty() {
            return Ok(Vec::new());
        }

        candidate_people.sort();
        candidate_people.dedup();
        let accepted_members = if candidate_people.is_empty() {
            None
        } else {
            match self
                .oncall_store
                .find_accepted_project_member_ids(project_id, &candidate_people)
                .await
            {
                Ok(members) => members,
                Err(err) => {
                    tracing::error!(
                        project_id = %project_id,
                        error = %err,
                        "Could not read who is a member of the project; evaluating on-duty status without that check."
                    );
                    None
                }
            }
        };

        let mut matched = Vec::new();
        for (pol_idx, rule_idx, targets) in per_rule {
            let resolved = ResolvedTargets {
                targets,
                members: accepted_members.clone(),
                off_hours: None,
            };
            let ways = resolved.ways_to(&user_lower);
            if !ways.is_empty() {
                matched.push((pol_idx, rule_idx, ways));
            }
        }
        Ok(matched)
    }

    /// Writes the run's line for a target it did not page (`writeSkipLine`): of its level
    /// `rule`, or of a direct page.
    pub(super) async fn add_skip_line(
        &self,
        run: &ExecutionLogRecord,
        rule: Option<&EscalationRuleRecord>,
        skipped: &SkippedTarget,
        now: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        self.oncall_store
            .add_execution_log_timeline(ExecutionLogTimelineRecord {
                id: Uuid::now_v7().to_string(),
                execution_log_id: run.id.clone(),
                project_id: run.project_id.clone(),
                on_call_duty_policy_id: run.on_call_duty_policy_id.clone(),
                escalation_rule_id: rule.map(|rule| rule.id.clone()),
                escalation_rule_order: rule.map(|rule| rule.order),
                alerted_user_id: skipped.user_id.clone(),
                team_id: skipped.through.team_id.clone(),
                schedule_id: skipped.through.schedule_id.clone(),
                is_next_in_rotation: skipped.through.is_next_in_rotation,
                overrided_by_user_id: skipped.covering_for_user_id.clone(),
                status: "Skipped".to_string(),
                status_message: skipped.reason.line(),
                is_skipped: true,
                created_at: now,
            })
            .await
    }
}

/// The line of somebody away until `until` with nobody named to cover for them
/// (`getAwayTimelineMessage`), the moment in UTC to the minute, as the feed reads it back.
fn away_line(until: DateTime<Utc>) -> String {
    format!(
        "Skipped because this user is away until {}, and nobody is named to cover for them.",
        until.format("%Y-%m-%d %H:%M UTC")
    )
}

/// Whom an override has cover for its person.
fn cover_of(ov: &UserOverrideRecord) -> Option<String> {
    ov.route_alerts_to_user_id
        .as_deref()
        .filter(|cover| !cover.is_empty())
        .map(str::to_lowercase)
}

/// A person a team or the page names (`resolveAlertRecipient`): paged themselves, or whoever
/// covers for them, or - away with nobody named to cover - nobody until the override ends. A
/// policy's own override comes before a global one; another policy's never counts, nor does one on
/// a schedule, which is about their turns in it only.
fn named_person(
    user_id: &str,
    team_id: Option<&str>,
    policy_id: Option<&str>,
    overrides: &[UserOverrideRecord],
    now: DateTime<Utc>,
) -> Target {
    let user_id = user_id.to_lowercase();
    let context = OverrideContext::of_policy(policy_id);
    let away = UserOverrideUtil::in_force(overrides, context, &user_id, now);
    Target::Person {
        away_until: away.filter(|ov| ov.is_skip()).map(|ov| ov.ends_at),
        recipient_user_id: away.and_then(cover_of).unwrap_or_else(|| user_id.clone()),
        original_user_id: user_id,
        is_skip_cover: false,
        through: PagedThrough {
            team_id: team_id.map(str::to_lowercase),
            ..PagedThrough::default()
        },
    }
}

/// Whoever is on call at `now` in the schedule `through` names, or comes after them in its
/// rotation. `read` is none for a schedule that is not there.
fn person_of_schedule(
    read: Option<&ReadSchedule>,
    through: PagedThrough,
    policy_id: Option<&str>,
    overrides: &[UserOverrideRecord],
    now: DateTime<Utc>,
) -> Target {
    let layers = read.map(|read| read.layers.as_slice()).unwrap_or_default();
    let schedule_id = through.schedule_id.clone();
    let context = OverrideContext {
        schedule_id: schedule_id.as_deref(),
        policy_id,
    };
    let nobody = |reason, through| Target::Nobody { reason, through };
    if through.is_next_in_rotation {
        // Nobody away is ever next.
        return match ScheduleResolution::next_in_rotation(layers, overrides, context, now) {
            NextInRotation::Person(user_id) => Target::Person {
                original_user_id: user_id.to_lowercase(),
                recipient_user_id: user_id.to_lowercase(),
                away_until: None,
                is_skip_cover: false,
                through,
            },
            NextInRotation::Nobody => nobody(SkipReason::NobodyNextInRotation, through),
            NextInRotation::NobodyOnCall => nobody(SkipReason::NobodyOnCall, through),
        };
    }
    match ScheduleResolution::current_on_call(layers, overrides, context, now) {
        Some(slice) => {
            // On call because their cover is no member of the project: named as whom the page was
            // to go to, for the run to say why it goes to them.
            let absent = UserOverrideUtil::in_force(overrides, context, &slice.user_id, now)
                .filter(|ov| ov.cover_is_no_member && slice.override_meta.is_none())
                .and_then(cover_of);
            if let Some(cover) = absent {
                return Target::Person {
                    original_user_id: slice.user_id.to_lowercase(),
                    recipient_user_id: cover,
                    away_until: None,
                    is_skip_cover: false,
                    through,
                };
            }
            let recipient_user_id = slice.user_id.to_lowercase();
            let is_skip_cover = slice
                .override_meta
                .as_ref()
                .is_some_and(|meta| meta.is_skip);
            let covered = slice
                .override_meta
                .map(|meta| meta.original_user_id.to_lowercase());
            Target::Person {
                original_user_id: covered.unwrap_or_else(|| recipient_user_id.clone()),
                recipient_user_id,
                away_until: None,
                is_skip_cover,
                through,
            }
        }
        None => nobody(SkipReason::NobodyOnCall, through),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schedule_math::{LayerConfig, RestrictionTimes, RotationInterval, RotationUnit};
    use chrono::TimeZone;

    const ANN: &str = "ann";
    const BEN: &str = "ben";
    const FAY: &str = "fay";

    fn person(original: &str, recipient: &str, through: &PagedThrough) -> Target {
        Target::Person {
            original_user_id: original.to_string(),
            recipient_user_id: recipient.to_string(),
            away_until: None,
            is_skip_cover: false,
            through: through.clone(),
        }
    }

    fn steps(targets: Vec<Target>, members: &[&str], passed_on: &[&str]) -> Vec<TargetStep> {
        let ids = |ids: &[&str]| ids.iter().map(|id| (*id).to_string()).collect();
        ResolvedTargets {
            targets,
            members: Some(ids(members)),
            off_hours: None,
        }
        .into_steps(&ids(passed_on))
    }

    fn page(user_id: &str, covering_for: Option<&str>, through: &PagedThrough) -> TargetStep {
        TargetStep::Page(TargetPerson {
            user_id: user_id.to_string(),
            covering_for_user_id: covering_for.map(str::to_string),
            through: through.clone(),
        })
    }

    fn skip(
        reason: SkipReason,
        user_id: &str,
        covering_for: Option<&str>,
        through: &PagedThrough,
    ) -> TargetStep {
        TargetStep::Skip(SkippedTarget {
            reason,
            user_id: Some(user_id.to_string()),
            covering_for_user_id: covering_for.map(str::to_string),
            through: through.clone(),
        })
    }

    /// The person themselves, as a member of a team, on call in a schedule, next in a rotation.
    fn every_way() -> [PagedThrough; 4] {
        let id = |id: &str| Some(id.to_string());
        [
            PagedThrough::default(),
            PagedThrough {
                team_id: id("night"),
                ..PagedThrough::default()
            },
            PagedThrough {
                schedule_id: id("rota"),
                ..PagedThrough::default()
            },
            PagedThrough {
                schedule_id: id("rota"),
                is_next_in_rotation: true,
                ..PagedThrough::default()
            },
        ]
    }

    #[test]
    fn a_cover_who_is_no_member_is_passed_over_and_the_person_away_is_paged() {
        for through in every_way() {
            assert_eq!(
                steps(vec![person(ANN, FAY, &through)], &[ANN], &[]),
                vec![
                    skip(SkipReason::NotAProjectMember, FAY, Some(ANN), &through),
                    page(ANN, None, &through),
                ]
            );
            // Neither is a member: nobody is paged for it.
            assert_eq!(
                steps(vec![person(ANN, FAY, &through)], &[], &[]),
                vec![skip(
                    SkipReason::NotAProjectMember,
                    FAY,
                    Some(ANN),
                    &through
                )]
            );
            // The cover joined.
            assert_eq!(
                steps(vec![person(ANN, FAY, &through)], &[ANN, FAY], &[]),
                vec![page(FAY, Some(ANN), &through)]
            );
        }
    }

    #[test]
    fn nobody_is_paged_twice_whatever_names_them_again() {
        let [themselves, by_team, ..] = every_way();
        assert_eq!(
            steps(
                vec![
                    person(ANN, FAY, &by_team),
                    person(ANN, FAY, &themselves),
                    person(BEN, ANN, &by_team),
                ],
                &[ANN, BEN],
                &[],
            ),
            vec![
                skip(SkipReason::NotAProjectMember, FAY, Some(ANN), &by_team),
                page(ANN, None, &by_team),
                skip(SkipReason::NotAProjectMember, FAY, Some(ANN), &themselves),
                skip(SkipReason::NamedAlready, ANN, None, &themselves),
                skip(SkipReason::NamedAlready, ANN, None, &by_team),
            ]
        );
    }

    #[test]
    fn whoever_escalated_the_page_is_said_to_have_once() {
        let [themselves, by_team, ..] = every_way();
        assert_eq!(
            steps(
                vec![
                    person(ANN, ANN, &by_team),
                    person(ANN, ANN, &themselves),
                    person(BEN, ANN, &themselves),
                ],
                &[ANN, BEN],
                &[ANN],
            ),
            vec![skip(SkipReason::PassedOn, ANN, None, &by_team)]
        );
    }

    #[test]
    fn the_away_line_says_until_when_to_the_minute_in_utc() -> Result<(), Box<dyn std::error::Error>>
    {
        let until = Utc
            .with_ymd_and_hms(2026, 10, 17, 9, 0, 59)
            .single()
            .ok_or("no such moment")?;
        assert_eq!(
            away_line(until),
            "Skipped because this user is away until 2026-10-17 09:00 UTC, and nobody is named to cover for them."
        );
        Ok(())
    }

    fn override_of(user: &str, cover: Option<&str>, policy: Option<&str>) -> UserOverrideRecord {
        let starts_at = Utc::now() - Duration::hours(1);
        UserOverrideRecord {
            override_user_id: user.to_string(),
            route_alerts_to_user_id: cover.map(str::to_string),
            on_call_duty_policy_id: policy.map(str::to_string),
            on_call_duty_policy_schedule_id: None,
            starts_at,
            ends_at: starts_at + Duration::hours(4),
            cover_is_no_member: false,
        }
    }

    fn on_schedule(user: &str, cover: Option<&str>, schedule: &str) -> UserOverrideRecord {
        UserOverrideRecord {
            on_call_duty_policy_schedule_id: Some(schedule.to_string()),
            ..override_of(user, cover, None)
        }
    }

    /// A schedule `id` of [`ANN`] and [`BEN`], whose turns are a day each.
    fn rota(id: &str, now: DateTime<Utc>) -> ReadSchedule {
        ReadSchedule {
            schedule: OnCallScheduleRecord {
                id: id.to_string(),
                project_id: "proj".to_string(),
                name: "Primary".to_string(),
                timezone: Some("UTC".to_string()),
                covers_only_active_hours: false,
                roster_off_hours_until: None,
                current_user_id_on_roster: None,
                next_user_id_on_roster: None,
                shift_config_version: 0,
                owner_team_ids: Vec::new(),
                owner_user_ids: Vec::new(),
                label_ids: Vec::new(),
                layers: Vec::new(),
            },
            layers: vec![LayerInput {
                layer_id: "L1".to_string(),
                priority: 1,
                config: LayerConfig {
                    start_date_time_of_layer: now - Duration::days(3),
                    hand_off_time: now - Duration::hours(1),
                    rotation: RotationInterval::new(RotationUnit::Day, 1),
                    restriction_times: RestrictionTimes::default(),
                    timezone: Some("UTC".to_string()),
                },
                users: vec![ANN.to_string(), BEN.to_string()],
                holidays: Vec::new(),
            }],
        }
    }

    fn through_schedule(id: &str, is_next_in_rotation: bool) -> PagedThrough {
        PagedThrough {
            team_id: None,
            schedule_id: Some(id.to_string()),
            is_next_in_rotation,
        }
    }

    #[test]
    fn a_person_is_covered_or_away_by_the_global_overrides_and_the_policys_own() {
        let now = Utc::now();
        let covered = [override_of("ada", Some("grace"), None)];
        assert!(matches!(
            named_person("ADA", None, None, &covered, now),
            Target::Person { ref original_user_id, ref recipient_user_id, away_until: None, .. }
                if original_user_id == "ada" && recipient_user_id == "grace"
        ));
        let away = [override_of("ada", None, None)];
        assert!(matches!(
            named_person("ada", Some("TEAM"), None, &away, now),
            Target::Person { ref recipient_user_id, away_until: Some(_), ref through, .. }
                if recipient_user_id == "ada" && through.team_id.as_deref() == Some("team")
        ));
        // Another policy's own override never decides, nor does one for a page with no policy.
        let of_policy = [override_of("ada", Some("grace"), Some("policy"))];
        for (policy_id, paged) in [
            (None, "ada"),
            (Some("another"), "ada"),
            (Some("policy"), "grace"),
        ] {
            assert!(matches!(
                named_person("ada", None, policy_id, &of_policy, now),
                Target::Person { ref recipient_user_id, away_until: None, .. }
                    if recipient_user_id == paged
            ));
        }
    }

    /// A schedule skip override (person away with no named substitute) passes the turn to the next
    /// person in the rotation and MUST record `covering_for_user_id` as the skipped person
    /// (#21651), while never falling back to paging the away person if the stand-in left the
    /// project.
    #[test]
    fn a_schedule_skip_override_records_covering_for_and_does_not_fall_back_to_away_person() {
        let now = Utc::now();
        let schedule = rota("rota", now);
        let through = through_schedule("rota", false);

        // Determine who holds the current turn without overrides, then skip them.
        let unskipped = person_of_schedule(Some(&schedule), through.clone(), None, &[], now);
        let (away_user, stand_in) = match unskipped {
            Target::Person {
                recipient_user_id, ..
            } if recipient_user_id == ANN => (ANN, BEN),
            _ => (BEN, ANN),
        };
        let skip_override = [override_of(away_user, None, None)];

        let target =
            person_of_schedule(Some(&schedule), through.clone(), None, &skip_override, now);
        // Stand-in is a project member -> paged as covering for the skipped person.
        assert_eq!(
            steps(vec![target.clone()], &[ANN, BEN], &[]),
            vec![page(stand_in, Some(away_user), &through)]
        );
        // Stand-in left the project -> skipped as NotAProjectMember, away person is NOT paged.
        assert_eq!(
            steps(vec![target], &[away_user], &[]),
            vec![skip(
                SkipReason::NotAProjectMember,
                stand_in,
                Some(away_user),
                &through
            )]
        );
    }

    /// One on a schedule is about the person's turns in it, and about nothing else (#16273): a
    /// policy that names them outright, or through a team, goes on paging them.
    #[test]
    fn an_override_on_a_schedule_never_stands_in_for_a_person_a_policy_names() {
        let now = Utc::now();
        for overrides in [
            [on_schedule(ANN, Some(FAY), "rota")],
            [on_schedule(ANN, None, "rota")],
        ] {
            for (team_id, policy_id) in [
                (None, None),
                (None, Some("policy")),
                (Some("night"), Some("policy")),
            ] {
                assert!(
                    matches!(
                        named_person(ANN, team_id, policy_id, &overrides, now),
                        Target::Person { ref recipient_user_id, away_until: None, .. }
                            if recipient_user_id == ANN
                    ),
                    "{team_id:?} {policy_id:?}"
                );
            }
        }
    }

    #[test]
    fn an_override_on_a_schedule_decides_for_that_schedule_whichever_policy_pages_it() {
        let now = Utc::now();
        let (primary, secondary) = (rota("primary", now), rota("secondary", now));
        let paged = |read: &ReadSchedule, is_next, policy_id, overrides: &[UserOverrideRecord]| {
            let through = through_schedule(&read.schedule.id, is_next);
            match person_of_schedule(Some(read), through, policy_id, overrides, now) {
                Target::Person {
                    recipient_user_id, ..
                } => recipient_user_id,
                Target::Nobody { reason, .. } => format!("{reason:?}"),
            }
        };
        let on_call = paged(&secondary, false, None, &[]);
        let after = paged(&secondary, true, None, &[]);

        // The others say otherwise, and are asked only where the schedule's own is not.
        let overrides = [
            override_of(&on_call, Some("global"), None),
            override_of(&on_call, Some("of policy"), Some("policy")),
            on_schedule(&on_call, Some(FAY), "SECONDARY"),
        ];
        for policy_id in [None, Some("policy"), Some("another")] {
            assert_eq!(paged(&secondary, false, policy_id, &overrides), FAY);
            assert_eq!(paged(&secondary, true, policy_id, &overrides), after);
        }
        assert_eq!(paged(&primary, false, None, &overrides), "global");
        assert_eq!(
            paged(&primary, false, Some("policy"), &overrides),
            "of policy"
        );

        // Skipped there, the turn goes on to whoever comes next; everywhere else it stays.
        let skipped = [on_schedule(&on_call, None, "secondary")];
        assert_eq!(paged(&secondary, false, Some("policy"), &skipped), after);
        assert_eq!(paged(&primary, false, Some("policy"), &skipped), on_call);
        // And they are not next either, while they are away from it.
        let next_away = [on_schedule(&after, Some(FAY), "secondary")];
        assert_eq!(
            paged(&secondary, true, None, &next_away),
            "NobodyNextInRotation"
        );
        assert_eq!(paged(&primary, true, None, &next_away), after);
    }
}
