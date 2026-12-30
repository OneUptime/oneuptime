-- The on-call runs that page because the severity of an incident or an alert changed, and a rule
-- matches it now (#20883): their pages say so, and do not call the record a new one. A run that is
-- not here pages for another reason.
CREATE TABLE IF NOT EXISTS public."ou_runs_for_new_severities" (
    "run_id" uuid PRIMARY KEY
        REFERENCES public."OnCallDutyPolicyExecutionLog" ("_id") ON DELETE CASCADE
);
