-- What a network alert policy that is off did with each of its monitors (Monitor.whileAlertPolicyIsOff,
-- not in the model): 'TurnedOff', or 'LeftAsItIs' where a person decided about the monitor. Nothing
-- while the policy is on. A policy that is turned on again turns on what it had turned off, and a
-- monitor that a person turned off stays off (#20583).
-- A nullable column with no default is added without rewriting the table.
ALTER TABLE public."Monitor"
    ADD COLUMN IF NOT EXISTS "whileAlertPolicyIsOff" character varying(20);

-- Of the policies that are off today: what is off is taken for theirs, and runs again when they are
-- turned on, as before. What runs, somebody turned on since: a policy that was turned off turned off
-- all it had.
UPDATE public."Monitor" AS monitor
SET "whileAlertPolicyIsOff" =
    CASE WHEN monitor."disableActiveMonitoring" THEN 'TurnedOff' ELSE 'LeftAsItIs' END
FROM public."NetworkAlertPolicy" AS policy
WHERE monitor."networkAlertPolicyId" = policy."_id" AND monitor."deletedAt" IS NULL
  AND (NOT policy."isEnabled"
       OR (policy."monitorTemplateId" IS NULL AND monitor."disableActiveMonitoring"));

-- Whoever switches such a monitor decides about it until its policy is on again. The database notes it
-- with the switch: people, the API, workflows and the release before this one, while it is replaced,
-- all write it. The policy writes its own mark after its own switch
-- (ou_domain_core::network_alert_policy_engine::while_off).
CREATE OR REPLACE FUNCTION public."ou_leave_switched_monitor_as_it_is"() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    NEW."whileAlertPolicyIsOff" := 'LeftAsItIs';
    RETURN NEW;
END;
$$;

DROP TRIGGER IF EXISTS "ou_leave_switched_monitor_as_it_is" ON public."Monitor";
CREATE TRIGGER "ou_leave_switched_monitor_as_it_is"
    BEFORE UPDATE OF "disableActiveMonitoring" ON public."Monitor"
    FOR EACH ROW WHEN (
        OLD."whileAlertPolicyIsOff" IS NOT NULL
        AND NEW."disableActiveMonitoring" IS DISTINCT FROM OLD."disableActiveMonitoring"
    )
    EXECUTE FUNCTION public."ou_leave_switched_monitor_as_it_is"();
