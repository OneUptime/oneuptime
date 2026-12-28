-- People who joined a project on a Rust server got four on-call rules that name no severity
-- (#17130), for the address of their account. A page goes by the rules of its severity, so
-- those rules paged nobody once a person had any other. The phones and browsers registered
-- there got no rule at all (they are the devices without a name), nor did a custom channel that
-- pages everyone for somebody who joined after it was added to everybody else's rules. Each of
-- them gets its rules in every severity of its project, as on joining and on registering now.
--
-- What people have set since stays. A severity somebody switched off gets no rule, an address
-- keeps the step it has after the same wait, and steps saved under "How to reach me" are left
-- as they were saved: OneUptime writes those at one moment for incidents and alerts, or for a
-- person, and no other rule of its own is written so.
WITH "step" AS MATERIALIZED (
    -- Each project's default ladder for a channel, or at once where it has none.
    SELECT project."_id" AS "projectId", method."channel", 0 AS "wait",
           'Critical'::text AS "level", 0 AS "repeat"
    FROM public."Project" AS project
    CROSS JOIN (VALUES ('Email'), ('Push')) AS method ("channel")
    WHERE COALESCE(jsonb_typeof(project."defaultPagingLadder"), 'null') <> 'array'
       OR project."defaultPagingLadder" = '[]'::jsonb
    UNION ALL
    SELECT project."_id", entry ->> 'channel', (entry ->> 'notifyAfterMinutes')::integer,
           CASE WHEN entry ->> 'pushNotificationLevel' = 'Standard'
                THEN 'Standard' ELSE 'Critical' END,
           CASE WHEN entry ->> 'repeatEveryMinutes' ~ '^[0-9]{1,2}$'
                THEN (entry ->> 'repeatEveryMinutes')::integer ELSE 0 END
    FROM public."Project" AS project
    CROSS JOIN LATERAL jsonb_array_elements(
        CASE WHEN jsonb_typeof(project."defaultPagingLadder") = 'array'
             THEN project."defaultPagingLadder" ELSE '[]'::jsonb END
    ) AS entry
    WHERE entry ->> 'channel' IN ('Email', 'Push')
      AND entry ->> 'notifyAfterMinutes' ~ '^[0-9]{1,4}$'
), "joined" AS (
    SELECT "projectId", "userId", "userEmailId", MIN("createdAt") AS "since"
    FROM public."UserNotificationRule"
    WHERE "incidentSeverityId" IS NULL
      AND "alertSeverityId" IS NULL
      AND "userEmailId" IS NOT NULL
      AND "userId" IS NOT NULL
      AND "createdByActorType" = 'System'
      AND "deletedAt" IS NULL
      AND "ruleType" IN (
          'When incident on-call policy is executed',
          'When incident episode on-call policy is executed',
          'When alert on-call policy is executed',
          'When alert episode on-call policy is executed'
      )
    GROUP BY "projectId", "userId", "userEmailId"
), "unpaged" AS (
    SELECT person."projectId", person."userId", person."userEmailId",
           NULL::uuid AS "userPushId", NULL::uuid AS "customNotificationChannelId",
           step."wait", step."level", step."repeat", person."since"
    FROM "joined" AS person
    JOIN "step" AS step
      ON step."projectId" = person."projectId" AND step."channel" = 'Email'
    UNION ALL
    SELECT device."projectId", device."userId", NULL, device."_id", NULL,
           step."wait", step."level", step."repeat", device."createdAt"
    FROM public."UserPush" AS device
    JOIN "step" AS step
      ON step."projectId" = device."projectId" AND step."channel" = 'Push'
    WHERE device."isVerified" = TRUE
      AND device."deviceName" IS NULL
      AND device."userId" IS NOT NULL
      AND device."deletedAt" IS NULL
      AND NOT EXISTS (
          SELECT 1 FROM public."UserNotificationRule" AS rule
          WHERE rule."userPushId" = device."_id" AND rule."deletedAt" IS NULL
      )
    UNION ALL
    SELECT person."projectId", person."userId", NULL, NULL, channel."_id",
           0, 'Critical', 0, person."since"
    FROM "joined" AS person
    CROSS JOIN public."CustomNotificationChannel" AS channel
    WHERE channel."isEnabled" = TRUE
      AND channel."pageEveryoneByDefault" = TRUE
      AND channel."addedToEveryonesRulesAt" IS NOT NULL
      AND channel."deletedAt" IS NULL
      AND NOT EXISTS (
          SELECT 1 FROM public."UserNotificationRule" AS rule
          WHERE rule."projectId" = person."projectId"
            AND rule."userId" = person."userId"
            AND rule."customNotificationChannelId" = channel."_id"
            AND rule."deletedAt" IS NULL
      )
), "savedSteps" AS (
    SELECT "projectId", "userId", "createdAt" AS "savedAt"
    FROM public."UserNotificationRule"
    WHERE "createdByActorType" = 'System'
      AND "deletedAt" IS NULL
      AND COALESCE("incidentSeverityId", "alertSeverityId") IS NOT NULL
      AND ("projectId", "userId") IN (SELECT "projectId", "userId" FROM "unpaged")
    GROUP BY "projectId", "userId", "createdAt"
    HAVING COUNT("createdByUserId") > 0
        OR (COUNT("incidentSeverityId") > 0 AND COUNT("alertSeverityId") > 0)
), "severity" AS (
    SELECT "projectId", "_id" AS "incidentSeverityId", NULL::uuid AS "alertSeverityId",
           kind."ruleType"
    FROM public."IncidentSeverity"
    CROSS JOIN (VALUES
        ('When incident on-call policy is executed'),
        ('When incident episode on-call policy is executed')
    ) AS kind ("ruleType")
    WHERE "deletedAt" IS NULL
    UNION ALL
    SELECT "projectId", NULL, "_id", kind."ruleType"
    FROM public."AlertSeverity"
    CROSS JOIN (VALUES
        ('When alert on-call policy is executed'),
        ('When alert episode on-call policy is executed')
    ) AS kind ("ruleType")
    WHERE "deletedAt" IS NULL
)
INSERT INTO public."UserNotificationRule" (
    "version", "projectId", "userId", "ruleType", "incidentSeverityId", "alertSeverityId",
    "userEmailId", "userPushId", "customNotificationChannelId", "notifyAfterMinutes",
    "pushNotificationLevel", "repeatEveryMinutes", "createdByActorType"
)
SELECT 1, method."projectId", method."userId", severity."ruleType",
       severity."incidentSeverityId", severity."alertSeverityId", method."userEmailId",
       method."userPushId", method."customNotificationChannelId", method."wait",
       method."level", method."repeat", 'System'
FROM "unpaged" AS method
JOIN "severity" AS severity ON severity."projectId" = method."projectId"
WHERE NOT EXISTS (
    SELECT 1 FROM "savedSteps" AS saved
    WHERE saved."projectId" = method."projectId"
      AND saved."userId" = method."userId"
      AND saved."savedAt" > method."since"
)
AND NOT EXISTS (
    SELECT 1 FROM public."UserNotificationRule" AS rule
    WHERE rule."projectId" = method."projectId"
      AND rule."userId" = method."userId"
      AND rule."ruleType" = severity."ruleType"
      AND rule."incidentSeverityId" IS NOT DISTINCT FROM severity."incidentSeverityId"
      AND rule."alertSeverityId" IS NOT DISTINCT FROM severity."alertSeverityId"
      AND rule."deletedAt" IS NULL
      AND (
          rule."isOptOut" = TRUE
          OR (
              rule."userEmailId" = method."userEmailId"
              AND rule."notifyAfterMinutes" = method."wait"
          )
      )
);

-- The rules without a severity are done with, where the project has severities to page by.
UPDATE public."UserNotificationRule" AS rule
SET "deletedAt" = now()
WHERE rule."incidentSeverityId" IS NULL
  AND rule."alertSeverityId" IS NULL
  AND rule."userEmailId" IS NOT NULL
  AND rule."createdByActorType" = 'System'
  AND rule."deletedAt" IS NULL
  AND (
      (
          rule."ruleType" IN (
              'When incident on-call policy is executed',
              'When incident episode on-call policy is executed'
          )
          AND EXISTS (
              SELECT 1 FROM public."IncidentSeverity" AS severity
              WHERE severity."projectId" = rule."projectId" AND severity."deletedAt" IS NULL
          )
      )
      OR (
          rule."ruleType" IN (
              'When alert on-call policy is executed',
              'When alert episode on-call policy is executed'
          )
          AND EXISTS (
              SELECT 1 FROM public."AlertSeverity" AS severity
              WHERE severity."projectId" = rule."projectId" AND severity."deletedAt" IS NULL
          )
      )
  );
