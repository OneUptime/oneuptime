//! What somebody hears of the on-call policies once they join the project or another of its teams,
//! or leave a team (Node's `OnCallJoinNotices` and `OnCallLeaveNotices`).
//!
//! - Whoever joined the project hears of every rule that pages them now: by name, by a team, or
//!   because they are on call in a schedule already. Nothing paged them while they were only
//!   invited, and nothing told them.
//! - A member who joined another team hears of the rules that name it, unless a rule names them,
//!   or a team they were in before.
//! - Whoever left a team and is still in the project hears of the policies that page them through
//!   nothing any more.
//!
//! Each hears of a policy once, however many of its rules it is about. A job decides this
//! ([`ou_auth::joined_and_left`]), and owes everybody what they are to be told in one go
//! ([`policy_notices`](super::policy_notices)): one that fails and runs again tells nobody twice.
//!
//! Whoever joined the project while they are on call in a schedule, or next, is also told of to
//! the policies that page it ([`handoff_posts`](super::handoff_posts)): the hand-off that put them
//! there said that nothing pages them. The turns that an override has them cover are theirs from
//! then on ([`tell_overrides`](super::schedule_roster::tell_overrides)): whoever is away had kept
//! them.

use super::handoff_posts::{Handoff, JustJoined};
use super::policy_notices::{named, rules_in_words, PolicyNotice};
use super::policy_rosters::Rosters;
use super::schedule_handoff::{
    db_err, join_names, read_handoff_policies, read_members, read_policies_still_paging,
    rules_in_order, HandoffRule,
};
use crate::hooks::open_policy_time_log_if_needed;
use crate::state::{DomainError, OnCallStore};
use chrono::{DateTime, Utc};
use ou_auth::joined_and_left::{MemberJoined, MembersLeft, RuleOfTeam};
use ou_model_hooks::on_call_now::ON_CALL_FOR_RULES;
use sqlx::{AssertSqlSafe, PgPool, Row};
use std::collections::HashSet;
use uuid::Uuid;

/// A team somebody is a member of, and since when.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Membership {
    id: Uuid,
    team: Uuid,
    team_name: String,
    since: DateTime<Utc>,
}

/// An escalation rule that pages somebody now, and through what.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RuleOfMember {
    policy_id: Uuid,
    policy_name: String,
    rule: HandoffRule,
    names_them: bool,
    /// Their teams that it names.
    teams: Vec<Uuid>,
    /// The schedules it names that they are on call in, and what those are called.
    on_call_in: Vec<(Uuid, String)>,
}

/// What somebody joined.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Joined {
    Project,
    /// The team of that name. They were in the project already.
    Team(String),
}

/// What somebody in the teams of `memberships` joined with the membership `joined_with`, or with
/// all of them, and which of the `rules` that page them now did not before. None when they are out
/// of that team again.
fn news(
    memberships: &[Membership],
    mut rules: Vec<RuleOfMember>,
    joined_with: Option<Uuid>,
) -> Option<(Joined, Vec<RuleOfMember>)> {
    let Some(joined_with) = joined_with else {
        return Some((Joined::Project, rules));
    };
    let this = memberships.iter().find(|it| it.id == joined_with)?;
    let teams_of = |are_older: bool| -> HashSet<Uuid> {
        let others = memberships.iter().filter(|it| it.id != this.id);
        others
            .filter(|it| ((it.since, it.id) < (this.since, this.id)) == are_older)
            .map(|it| it.team)
            .collect()
    };
    let older = teams_of(true);
    if older.is_empty() {
        // A team that took them in after this one has news of its own.
        let younger = teams_of(false);
        rules.retain(|rule| {
            rule.names_them
                || !rule.on_call_in.is_empty()
                || rule.teams.iter().any(|team| !younger.contains(team))
        });
        return Some((Joined::Project, rules));
    }
    rules.retain(|rule| {
        rule.teams.contains(&this.team)
            && !rule.names_them
            && !rule.teams.iter().any(|team| older.contains(team))
    });
    Some((Joined::Team(named(&this.team_name).to_string()), rules))
}

/// What they are told of one policy, which pages them by `rules` from now on.
fn notice_of_joining(
    project_id: Uuid,
    joined: &Joined,
    rules: &[RuleOfMember],
) -> Option<PolicyNotice> {
    let first = rules.first()?;
    let of_policy: Vec<HandoffRule> = rules.iter().map(|it| it.rule.clone()).collect();
    let (names, orders) = rules_in_words(&of_policy);
    let (whose, details, reason, context) = match joined {
        Joined::Project => (
            String::new(),
            format!(" for {names} {orders}, now that you have joined the project."),
            format!(
                "You have joined the project, so this on-call policy pages you from now on.{}",
                on_call_now(rules)
            ),
            names,
        ),
        Joined::Team(team) => (
            format!(" for team {team}"),
            format!(
                " for team {team} and {names} {orders}, now that you are a member of the team."
            ),
            format!(
                "You have joined the team {team}, so this on-call policy pages you from now on."
            ),
            format!("team {team}"),
        ),
    };
    Some(PolicyNotice {
        pages_them: true,
        project_id,
        policy_id: first.policy_id,
        policy_name: first.policy_name.clone(),
        rules: of_policy,
        whose,
        details,
        reason,
        context,
        team_id: None,
        schedule_id: None,
    })
}

/// " You are on call now on the roster of schedule Nights.", for the schedules of `rules` in whose
/// shift they joined; nothing without one.
fn on_call_now(rules: &[RuleOfMember]) -> String {
    let mut schedules: Vec<String> = Vec::new();
    for (_, name) in rules.iter().flat_map(|rule| &rule.on_call_in) {
        let name = named(name).to_string();
        if !schedules.contains(&name) {
            schedules.push(name);
        }
    }
    match schedules.as_slice() {
        [] => String::new(),
        [one] => format!(" You are on call now on the roster of schedule {one}."),
        several => format!(
            " You are on call now on the rosters of schedules {}.",
            join_names(several)
        ),
    }
}

/// What somebody is told of one policy, which paged them by `rules` for the teams they left.
fn notice_of_leaving(project_id: Uuid, rules: &[&RuleOfTeam]) -> Option<PolicyNotice> {
    let first = rules.first()?;
    let mut of_policy: Vec<HandoffRule> = Vec::new();
    let mut teams: Vec<String> = Vec::new();
    for rule in rules {
        if !of_policy.iter().any(|kept| kept.id == rule.rule_id) {
            of_policy.push(HandoffRule {
                id: rule.rule_id,
                name: rule.rule_name.clone(),
                order: rule.rule_order,
            });
        }
        let team = named(&rule.team_name).to_string();
        if !teams.contains(&team) {
            teams.push(team);
        }
    }
    teams.sort();
    let of_policy = rules_in_order(of_policy);
    let (names, orders) = rules_in_words(&of_policy);
    let several = teams.len() > 1;
    let teams = join_names(&teams);
    let (context, details, left) = if several {
        (
            format!("teams {teams}"),
            format!(" for teams {teams}, and {names} {orders}, now that you are no longer a member of those teams."),
            format!("the teams {teams}"),
        )
    } else {
        (
            format!("team {teams}"),
            format!(" for team {teams} and {names} {orders}, now that you are no longer a member of the team."),
            format!("the team {teams}"),
        )
    };
    Some(PolicyNotice {
        pages_them: false,
        project_id,
        policy_id: first.policy_id,
        policy_name: first.policy_name.clone(),
        rules: of_policy,
        whose: format!(" for {context}"),
        details,
        reason: format!(
            "You are no longer a member of {left}, so this on-call policy no longer pages you."
        ),
        context,
        team_id: None,
        schedule_id: None,
    })
}

/// What follows when somebody joined, or left.
#[derive(Debug, Default)]
pub(crate) struct News {
    /// What people are told of the policies, one for each of both.
    pub(crate) notices: Vec<(Uuid, PolicyNotice)>,
    /// What the policies are told: the shifts that somebody joined the project in.
    pub(crate) shifts: Vec<Handoff>,
    /// Whom somebody who joined covers for, now or later.
    pub(crate) covers_for: Vec<Uuid>,
}

/// What somebody who `joined` is told, and at `now` the policies that page them by a schedule.
/// Their on-call time is logged from now on, where it is not yet: a sign-in accepts invitations
/// without the hooks that do that.
pub(crate) async fn read_news_of_joining(
    pool: &PgPool,
    joined: &MemberJoined,
    now: DateTime<Utc>,
) -> Result<News, DomainError> {
    let memberships = read_memberships(pool, joined).await.map_err(db_err)?;
    if memberships.is_empty() {
        return Ok(News::default());
    }
    let rules = read_rules_that_page(pool, joined, &memberships)
        .await
        .map_err(db_err)?;
    for rule in &rules {
        let by_name = rule.names_them.then_some((None, None));
        let by_team = rule.teams.iter().map(|team| (Some(*team), None));
        let on_call = rule.on_call_in.iter().map(|(id, _)| (None, Some(*id)));
        for (team, schedule) in by_name.into_iter().chain(by_team).chain(on_call) {
            open_policy_time_log_if_needed(
                pool,
                joined.project_id,
                rule.policy_id,
                Some(rule.rule.id),
                team,
                schedule,
                joined.user_id,
            )
            .await;
        }
    }
    let Some((what, rules)) = news(&memberships, rules, joined.membership_id) else {
        return Ok(News::default());
    };
    Ok(News {
        notices: rules
            .chunk_by(|a, b| a.policy_id == b.policy_id)
            .filter_map(|of_policy| notice_of_joining(joined.project_id, &what, of_policy))
            .map(|notice| (joined.user_id, notice))
            .collect(),
        shifts: match what {
            Joined::Project if !joined.is_late => read_shifts_joined_in(pool, joined, now).await?,
            // The policies were told as they joined the project.
            Joined::Project | Joined::Team(_) => Vec::new(),
        },
        covers_for: read_whom_they_cover_for(pool, joined, now)
            .await
            .map_err(db_err)?,
    })
}

/// Whom somebody who `joined` is named to cover for, in overrides that are not over at `now`.
async fn read_whom_they_cover_for(
    pool: &PgPool,
    joined: &MemberJoined,
    now: DateTime<Utc>,
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT DISTINCT "overrideUserId" FROM "OnCallDutyPolicyUserOverride"
           WHERE "projectId" = $1 AND "routeAlertsToUserId" = $2 AND "endsAt" > $3
             AND "overrideUserId" IS NOT NULL AND "deletedAt" IS NULL"#,
    )
    .bind(joined.project_id)
    .bind(joined.user_id)
    .bind(now)
    .fetch_all(pool)
    .await
}

/// The shifts at `now` in which somebody who `joined` the project is on call, or next, one for
/// each policy that has them there (`OnCallHandoffPosts.postJoinedDuringShift`). Who is on call is
/// read off the rosters; one whose time is over is the next hand-off's to tell.
async fn read_shifts_joined_in(
    pool: &PgPool,
    joined: &MemberJoined,
    now: DateTime<Utc>,
) -> Result<Vec<Handoff>, DomainError> {
    let schedules: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT schedule."_id" FROM "OnCallDutyPolicySchedule" schedule
           WHERE schedule."projectId" = $1 AND schedule."deletedAt" IS NULL
             AND ($2 IN (schedule."currentUserIdOnRoster", schedule."nextUserIdOnRoster")
                  OR EXISTS (SELECT 1 FROM "ou_policy_rosters" own
                             WHERE own."schedule_id" = schedule."_id"
                               AND $2 IN (own."current_user_id", own."next_user_id")))
           ORDER BY schedule."createdAt", schedule."_id""#,
    )
    .bind(joined.project_id)
    .bind(joined.user_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let mut shifts = Vec::new();
    for schedule in schedules {
        let Some(rosters) = Rosters::read(pool, schedule).await.map_err(db_err)? else {
            continue;
        };
        let policies = read_handoff_policies(pool, schedule)
            .await
            .map_err(db_err)?;
        for policy in policies {
            let roster = rosters.of(policy.policy_id);
            let just_joined = if roster.current_user_id == Some(joined.user_id) {
                JustJoined::OnCall
            } else if roster.next_user_id == Some(joined.user_id) {
                JustJoined::Next
            } else {
                continue;
            };
            if roster
                .handoff_at
                .is_some_and(|handoff_at| handoff_at <= now)
            {
                continue;
            }
            let people: Vec<Uuid> = [roster.current_user_id, roster.next_user_id]
                .into_iter()
                .flatten()
                .collect();
            let members = read_members(pool, joined.project_id, &people)
                .await
                .map_err(db_err)?;
            shifts.push(Handoff {
                just_joined: Some(just_joined),
                ..policy.handoff(schedule, roster, roster, |id| members.contains(&id))
            });
        }
    }
    Ok(shifts)
}

/// What those who `left` teams are told at `now`, one notice for each of them and policy.
pub(crate) async fn read_news_of_leaving(
    pool: &PgPool,
    store: &dyn OnCallStore,
    left: &MembersLeft,
    now: DateTime<Utc>,
) -> Result<News, DomainError> {
    let people: Vec<Uuid> = left.leavers.iter().map(|it| it.user_id).collect();
    let members = read_members(pool, left.project_id, &people)
        .await
        .map_err(db_err)?;
    let mut notices = Vec::new();
    for leaver in &left.leavers {
        if !members.contains(&leaver.user_id) {
            continue;
        }
        let rules: Vec<&RuleOfTeam> = left
            .rules
            .iter()
            .filter(|rule| leaver.team_ids.contains(&rule.team_id))
            .collect();
        let mut policies: Vec<Uuid> = rules.iter().map(|rule| rule.policy_id).collect();
        policies.sort_unstable();
        policies.dedup();
        let still_paging = read_policies_still_paging(
            pool,
            store,
            left.project_id,
            leaver.user_id,
            &policies,
            now,
        )
        .await?;
        for policy in policies {
            if still_paging.contains(&policy) {
                continue;
            }
            let of_policy: Vec<&RuleOfTeam> = rules
                .iter()
                .filter(|rule| rule.policy_id == policy)
                .copied()
                .collect();
            if let Some(notice) = notice_of_leaving(left.project_id, &of_policy) {
                notices.push((leaver.user_id, notice));
            }
        }
    }
    Ok(News {
        notices,
        ..News::default()
    })
}

/// The teams they are members of now.
async fn read_memberships(
    pool: &PgPool,
    joined: &MemberJoined,
) -> Result<Vec<Membership>, sqlx::Error> {
    let rows: Vec<(Uuid, Uuid, Option<String>, DateTime<Utc>)> = sqlx::query_as(
        r#"SELECT member."_id", member."teamId", team."name", member."createdAt"
           FROM "TeamMember" member
           JOIN "Team" team ON team."_id" = member."teamId" AND team."deletedAt" IS NULL
           WHERE member."projectId" = $1 AND member."userId" = $2
             AND member."hasAcceptedInvitation" = TRUE AND member."deletedAt" IS NULL"#,
    )
    .bind(joined.project_id)
    .bind(joined.user_id)
    .fetch_all(pool)
    .await?;
    let memberships = rows.into_iter().map(|(id, team, name, since)| Membership {
        id,
        team,
        team_name: name.unwrap_or_default(),
        since,
    });
    Ok(memberships.collect())
}

/// Every rule that pages them now, the rules of a policy together and in their order; an archived
/// policy pages nobody. Who is on call is read off each schedule's roster, as its hand-offs keep it.
async fn read_rules_that_page(
    pool: &PgPool,
    joined: &MemberJoined,
    memberships: &[Membership],
) -> Result<Vec<RuleOfMember>, sqlx::Error> {
    let teams: Vec<Uuid> = memberships.iter().map(|it| it.team).collect();
    let rows = sqlx::query(AssertSqlSafe(format!(
        r#"SELECT policy."_id" AS "policyId", policy."name" AS "policyName",
                  rule."_id" AS "ruleId", rule."name" AS "ruleName", rule."order" AS "ruleOrder",
                  path."teamId", path."scheduleId", path."scheduleName"
           FROM (
               SELECT "onCallDutyPolicyEscalationRuleId" AS "ruleId", NULL::uuid AS "teamId",
                      NULL::uuid AS "scheduleId", NULL::text AS "scheduleName"
               FROM "OnCallDutyPolicyEscalationRuleUser"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
               UNION
               SELECT "onCallDutyPolicyEscalationRuleId", "teamId", NULL::uuid, NULL::text
               FROM "OnCallDutyPolicyEscalationRuleTeam"
               WHERE "projectId" = $1 AND "teamId" = ANY($3::uuid[]) AND "deletedAt" IS NULL
               UNION
               SELECT on_call.rule_id, NULL::uuid, on_call.schedule_id, on_call.schedule_name::text
               FROM ({ON_CALL_FOR_RULES}) on_call
               WHERE on_call.project_id = $1 AND on_call.user_id = $2
           ) path
           JOIN "OnCallDutyPolicyEscalationRule" rule
             ON rule."_id" = path."ruleId" AND rule."deletedAt" IS NULL
           JOIN "OnCallDutyPolicy" policy
             ON policy."_id" = rule."onCallDutyPolicyId" AND policy."deletedAt" IS NULL
            AND NOT policy."isArchived"
           ORDER BY policy."name", policy."_id", rule."order" NULLS LAST, rule."_id",
                    path."scheduleName""#
    )))
    .bind(joined.project_id)
    .bind(joined.user_id)
    .bind(&teams)
    .fetch_all(pool)
    .await?;
    let mut rules: Vec<RuleOfMember> = Vec::new();
    for row in &rows {
        let text = |column: &str| -> Result<String, sqlx::Error> {
            let text: Option<String> = row.try_get(column)?;
            Ok(text.unwrap_or_default())
        };
        let id: Uuid = row.try_get("ruleId")?;
        if rules.last().is_none_or(|rule| rule.rule.id != id) {
            rules.push(RuleOfMember {
                policy_id: row.try_get("policyId")?,
                policy_name: text("policyName")?,
                rule: HandoffRule {
                    id,
                    name: text("ruleName")?,
                    order: row.try_get("ruleOrder")?,
                },
                names_them: false,
                teams: Vec::new(),
                on_call_in: Vec::new(),
            });
        }
        let Some(rule) = rules.last_mut() else {
            continue;
        };
        let team: Option<Uuid> = row.try_get("teamId")?;
        let schedule: Option<Uuid> = row.try_get("scheduleId")?;
        match (team, schedule) {
            (Some(team), _) => rule.teams.push(team),
            (None, Some(schedule)) => rule.on_call_in.push((schedule, text("scheduleName")?)),
            (None, None) => rule.names_them = true,
        }
    }
    Ok(rules)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    const PROJECT: Uuid = Uuid::from_u128(1);
    const SRE: Uuid = Uuid::from_u128(11);
    const BACKEND: Uuid = Uuid::from_u128(12);
    const NIGHTS: Uuid = Uuid::from_u128(21);

    fn membership(id: u128, team: Uuid, minutes: i64) -> Membership {
        Membership {
            id: Uuid::from_u128(id),
            team,
            team_name: "Backend".to_string(),
            since: DateTime::UNIX_EPOCH + Duration::minutes(minutes),
        }
    }

    /// The rule at `order` of the policy "Payments".
    fn rule(order: i32, names_them: bool, teams: &[Uuid], on_call_in: &[Uuid]) -> RuleOfMember {
        RuleOfMember {
            policy_id: Uuid::from_u128(2),
            policy_name: "Payments".to_string(),
            rule: HandoffRule {
                id: Uuid::from_u128(100 + order.unsigned_abs() as u128),
                name: format!("Level {order}"),
                order: Some(order),
            },
            names_them,
            teams: teams.to_vec(),
            on_call_in: on_call_in
                .iter()
                .map(|id| (*id, "Nights".to_string()))
                .collect(),
        }
    }

    fn orders(rules: &[RuleOfMember]) -> Vec<Option<i32>> {
        rules.iter().map(|rule| rule.rule.order).collect()
    }

    #[test]
    fn whoever_joins_hears_of_what_did_not_page_them_before() {
        let rules = vec![
            rule(1, true, &[BACKEND], &[]),
            rule(2, false, &[BACKEND], &[]),
            rule(3, false, &[SRE, BACKEND], &[]),
            rule(4, false, &[], &[NIGHTS]),
            rule(5, false, &[BACKEND], &[NIGHTS]),
        ];
        let sre = membership(31, SRE, 0);
        let backend = membership(32, BACKEND, 5);
        let both = [backend, sre];
        let of = |joined_with: Option<u128>, memberships: &[Membership]| {
            news(memberships, rules.clone(), joined_with.map(Uuid::from_u128))
                .map(|(joined, rules)| (joined, orders(&rules)))
        };

        // By their invitations: everything.
        let all = [1, 2, 3, 4, 5].map(Some).to_vec();
        assert_eq!(of(None, &both), Some((Joined::Project, all.clone())));
        // With their first team: not what only the second one, whose news is its own, brings.
        let without_backend = [1, 3, 4, 5].map(Some).to_vec();
        assert_eq!(
            of(Some(31), &both),
            Some((Joined::Project, without_backend))
        );
        assert_eq!(of(Some(32), &both[..1]), Some((Joined::Project, all)));
        // With the second: what neither named them nor their first team. Being on call ends.
        let by_backend = [2, 5].map(Some).to_vec();
        assert_eq!(
            of(Some(32), &both),
            Some((Joined::Team("Backend".to_string()), by_backend))
        );
        // They are out of it again.
        assert_eq!(of(Some(33), &both), None);
    }

    #[test]
    fn a_policy_is_told_of_once_with_each_of_its_rules() {
        let rules = [
            rule(1, true, &[], &[NIGHTS]),
            rule(3, false, &[], &[NIGHTS, SRE]),
        ];
        let words = |joined: &Joined, rules: &[RuleOfMember]| {
            notice_of_joining(PROJECT, joined, rules)
                .map(|it| [it.whose, it.details, it.reason, it.context])
        };
        assert_eq!(
            words(&Joined::Project, &rules),
            Some([
                "".to_string(),
                " for escalation rules Level 1 and Level 3 with orders 1 and 3, now that you have joined the project.".to_string(),
                "You have joined the project, so this on-call policy pages you from now on. You are on call now on the roster of schedule Nights.".to_string(),
                "escalation rules Level 1 and Level 3".to_string(),
            ])
        );
        assert_eq!(
            words(&Joined::Team("Backend".to_string()), &rules[..1]),
            Some([
                " for team Backend".to_string(),
                " for team Backend and escalation rule Level 1 with order 1, now that you are a member of the team.".to_string(),
                "You have joined the team Backend, so this on-call policy pages you from now on.".to_string(),
                "team Backend".to_string(),
            ])
        );
        assert_eq!(words(&Joined::Project, &[]), None);

        let left = |team_name: &str, order: i32| RuleOfTeam {
            team_id: SRE,
            team_name: team_name.to_string(),
            policy_id: Uuid::from_u128(2),
            policy_name: "Payments".to_string(),
            rule_id: Uuid::from_u128(100 + order.unsigned_abs() as u128),
            rule_name: format!("Level {order}"),
            rule_order: Some(order),
        };
        let (sre, backend, both) = (left("SRE", 3), left("Backend", 1), left("SRE", 1));
        let words = |rules: &[&RuleOfTeam]| {
            notice_of_leaving(PROJECT, rules)
                .map(|it| [it.whose, it.details, it.reason, it.context])
        };
        assert_eq!(
            words(&[&sre, &backend, &both]),
            Some([
                " for teams Backend and SRE".to_string(),
                " for teams Backend and SRE, and escalation rules Level 1 and Level 3 with orders 1 and 3, now that you are no longer a member of those teams.".to_string(),
                "You are no longer a member of the teams Backend and SRE, so this on-call policy no longer pages you.".to_string(),
                "teams Backend and SRE".to_string(),
            ])
        );
        assert_eq!(
            words(&[&sre]),
            Some([
                " for team SRE".to_string(),
                " for team SRE and escalation rule Level 3 with order 3, now that you are no longer a member of the team.".to_string(),
                "You are no longer a member of the team SRE, so this on-call policy no longer pages you.".to_string(),
                "team SRE".to_string(),
            ])
        );
    }
}
