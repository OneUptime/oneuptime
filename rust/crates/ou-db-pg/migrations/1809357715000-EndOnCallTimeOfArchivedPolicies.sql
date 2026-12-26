-- Nobody is on call for an archived policy, but their time on call for it went on (#18149): it did not
-- end as the policy was archived, or was started again later. It ends where the policy was changed
-- last, which is when it was archived, or later.
UPDATE public."OnCallDutyPolicyTimeLog" AS log
SET "endsAt" = GREATEST(log."startsAt", policy."updatedAt"),
    "updatedAt" = now(),
    "version" = log."version" + 1
FROM public."OnCallDutyPolicy" AS policy
WHERE policy."_id" = log."onCallDutyPolicyId" AND policy."isArchived"
  AND log."endsAt" IS NULL AND log."deletedAt" IS NULL;
