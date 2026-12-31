-- A user override can be on one on-call schedule: the shifts of the person who is away on that
-- schedule and nothing else, whichever on-call policies page it (#16273). Every override there is
-- names no schedule, and goes on applying to its policy, or to every policy.
ALTER TABLE public."OnCallDutyPolicyUserOverride"
    ADD COLUMN IF NOT EXISTS "onCallDutyPolicyScheduleId" uuid;

DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'FK_dcce0c74378f4b1ebf1520d3c0d') THEN
        ALTER TABLE public."OnCallDutyPolicyUserOverride"
            ADD CONSTRAINT "FK_dcce0c74378f4b1ebf1520d3c0d" FOREIGN KEY ("onCallDutyPolicyScheduleId")
            REFERENCES public."OnCallDutyPolicySchedule"("_id") ON DELETE CASCADE ON UPDATE NO ACTION NOT VALID;
    END IF;
    -- On a schedule or on a policy, never on both: each would say something else of whom it is for.
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'CHK_user_override_has_one_scope') THEN
        ALTER TABLE public."OnCallDutyPolicyUserOverride"
            ADD CONSTRAINT "CHK_user_override_has_one_scope"
            CHECK ("onCallDutyPolicyId" IS NULL OR "onCallDutyPolicyScheduleId" IS NULL) NOT VALID;
    END IF;
END $$;

ALTER TABLE public."OnCallDutyPolicyUserOverride" VALIDATE CONSTRAINT "FK_dcce0c74378f4b1ebf1520d3c0d";
ALTER TABLE public."OnCallDutyPolicyUserOverride" VALIDATE CONSTRAINT "CHK_user_override_has_one_scope";

-- The overrides of a schedule, for its page and for deleting it. Partial: most name none.
CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_dcce0c74378f4b1ebf1520d3c0"
    ON public."OnCallDutyPolicyUserOverride" ("onCallDutyPolicyScheduleId")
    WHERE "onCallDutyPolicyScheduleId" IS NOT NULL;
