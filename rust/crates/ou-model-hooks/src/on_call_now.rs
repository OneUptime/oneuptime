//! Who is on call now for the escalation rules that page whoever is on call in a schedule, as the
//! hand-offs of the schedules keep it.

/// Reads it, for each of these rules and schedules: `project_id`, `policy_id`, `rule_id`,
/// `schedule_id`, `schedule_name`, and `user_id`, who is on call, or none. A policy whose own
/// overrides put somebody else on call has a roster of its own (`ou_policy_rosters`); for every
/// other policy it is whom the schedule names.
pub const ON_CALL_FOR_RULES: &str = r#"
    SELECT paged."projectId" AS project_id, paged."onCallDutyPolicyId" AS policy_id,
           paged."onCallDutyPolicyEscalationRuleId" AS rule_id,
           schedule."_id" AS schedule_id, schedule."name" AS schedule_name,
           CASE WHEN own."policy_id" IS NULL THEN schedule."currentUserIdOnRoster"
                ELSE own."current_user_id" END AS user_id
    FROM "OnCallDutyPolicyEscalationRuleSchedule" paged
    JOIN "OnCallDutyPolicySchedule" schedule
      ON schedule."_id" = paged."onCallDutyPolicyScheduleId" AND schedule."deletedAt" IS NULL
    LEFT JOIN "ou_policy_rosters" own
      ON own."schedule_id" = schedule."_id" AND own."policy_id" = paged."onCallDutyPolicyId"
    WHERE paged."deletedAt" IS NULL AND NOT COALESCE(paged."pageNextInRotation", FALSE)"#;
