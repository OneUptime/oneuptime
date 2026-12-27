-- Who is on call for a policy through one of its schedules, and who is next, while that is not what
-- the schedule's own columns say (OnCallDutyPolicySchedule.currentUserIdOnRoster and the others):
-- several policies page the schedule, and this one has overrides of its own (#20889). Its people and
-- channels hear of a change against this row; the policies without one hear what changes in the
-- schedule, as all of them did. No policy has a row to begin with: what the schedule says is what
-- its people were told.
CREATE TABLE IF NOT EXISTS public."ou_policy_rosters" (
    "schedule_id" uuid NOT NULL
        REFERENCES public."OnCallDutyPolicySchedule" ("_id") ON DELETE CASCADE,
    "policy_id" uuid NOT NULL REFERENCES public."OnCallDutyPolicy" ("_id") ON DELETE CASCADE,
    "current_user_id" uuid REFERENCES public."User" ("_id") ON DELETE SET NULL,
    "start_at" timestamp with time zone,
    "handoff_at" timestamp with time zone,
    "next_user_id" uuid REFERENCES public."User" ("_id") ON DELETE SET NULL,
    "next_start_at" timestamp with time zone,
    "next_handoff_at" timestamp with time zone,
    "turn_key" text,
    "off_hours_until" timestamp with time zone,
    PRIMARY KEY ("schedule_id", "policy_id")
);
