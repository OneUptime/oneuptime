-- A Slack, Microsoft Teams or Mattermost account or a webhook that somebody added on a Rust
-- server got no notification rules (#17280), so no page went there. Each gets them now, as on
-- being added: in every severity at the steps of the project's default ladder, or at once where
-- it has none, and for both shift messages.
--
-- Only what was added since a Rust server first brought this database up to date, and is named by
-- no rule: on a Node server, a method without rules is one whose person removed them. What people
-- have set since stays. Who saved "How to reach me" after adding the method chose their steps
-- without it, and a severity somebody switched off gets no rule. A chat account that is not the
-- one its person signed in to gets none either: a request could name anybody's (#16927).
WITH "method" AS (
    SELECT "_id", "projectId", "userId", "createdAt", 'Slack' AS "channel",
           "slackUserId" AS "account"
    FROM public."UserSlack"
    WHERE "isVerified" = TRUE AND "deletedAt" IS NULL
    UNION ALL
    SELECT "_id", "projectId", "userId", "createdAt", 'MicrosoftTeams', "microsoftTeamsUserId"
    FROM public."UserMicrosoftTeams"
    WHERE "isVerified" = TRUE AND "deletedAt" IS NULL
    UNION ALL
    SELECT "_id", "projectId", "userId", "createdAt", 'Mattermost', "mattermostUserId"
    FROM public."UserMattermost"
    WHERE "isVerified" = TRUE AND "deletedAt" IS NULL
    UNION ALL
    SELECT "_id", "projectId", "userId", "createdAt", 'Webhook', NULL
    FROM public."UserWebhook"
    WHERE "deletedAt" IS NULL
), "unpaged" AS MATERIALIZED (
    SELECT method.*
    FROM "method" AS method
    WHERE method."userId" IS NOT NULL
      AND method."createdAt" > (SELECT MIN("appliedAt") FROM public.ou_schema_migrations)
      AND NOT EXISTS (
          SELECT 1 FROM public."UserNotificationRule" AS rule
          WHERE rule."userSlackId" = method."_id"
             OR rule."userMicrosoftTeamsId" = method."_id"
             OR rule."userMattermostId" = method."_id"
             OR rule."userWebhookId" = method."_id"
      )
      AND (
          method."channel" = 'Webhook'
          OR EXISTS (
              SELECT 1 FROM public."WorkspaceUserAuthToken" AS link
              WHERE link."projectId" = method."projectId"
                AND link."userId" = method."userId"
                AND link."workspaceType" = method."channel"
                AND link."workspaceUserId" = method."account"
                AND link."createdByUserId" IS NULL
                AND link."deletedAt" IS NULL
          )
      )
), "savedSteps" AS (
    -- OneUptime writes the steps of a save at one moment for incidents and alerts, or for a
    -- person. So are the rules a migration writes, which nobody chose.
    SELECT "projectId", "userId", "createdAt" AS "savedAt"
    FROM public."UserNotificationRule"
    WHERE "createdByActorType" = 'System'
      AND "deletedAt" IS NULL
      AND COALESCE("incidentSeverityId", "alertSeverityId") IS NOT NULL
      AND ("projectId", "userId") IN (SELECT "projectId", "userId" FROM "unpaged")
      AND "createdAt" NOT IN (SELECT "appliedAt" FROM public.ou_schema_migrations)
    GROUP BY "projectId", "userId", "createdAt"
    HAVING COUNT("createdByUserId") > 0
        OR (COUNT("incidentSeverityId") > 0 AND COUNT("alertSeverityId") > 0)
), "step" AS (
    SELECT project."_id" AS "projectId", way."channel", 0 AS "wait"
    FROM public."Project" AS project
    CROSS JOIN (
        VALUES ('Slack'), ('MicrosoftTeams'), ('Mattermost'), ('Webhook')
    ) AS way ("channel")
    WHERE COALESCE(jsonb_typeof(project."defaultPagingLadder"), 'null') <> 'array'
       OR project."defaultPagingLadder" = '[]'::jsonb
    UNION
    SELECT project."_id", entry ->> 'channel', (entry ->> 'notifyAfterMinutes')::integer
    FROM public."Project" AS project
    CROSS JOIN LATERAL jsonb_array_elements(
        CASE WHEN jsonb_typeof(project."defaultPagingLadder") = 'array'
             THEN project."defaultPagingLadder" ELSE '[]'::jsonb END
    ) AS entry
    WHERE entry ->> 'notifyAfterMinutes' ~ '^[0-9]{1,4}$'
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
), "rule" AS (
    SELECT method."_id" AS "methodId", severity."ruleType", severity."incidentSeverityId",
           severity."alertSeverityId", step."wait"
    FROM "unpaged" AS method
    JOIN "severity" AS severity ON severity."projectId" = method."projectId"
    JOIN "step" AS step
      ON step."projectId" = method."projectId" AND step."channel" = method."channel"
    WHERE NOT EXISTS (
        SELECT 1 FROM "savedSteps" AS saved
        WHERE saved."projectId" = method."projectId"
          AND saved."userId" = method."userId"
          AND saved."savedAt" > method."createdAt"
    )
    AND NOT EXISTS (
        SELECT 1 FROM public."UserNotificationRule" AS off
        WHERE off."projectId" = method."projectId"
          AND off."userId" = method."userId"
          AND off."ruleType" = severity."ruleType"
          AND off."incidentSeverityId" IS NOT DISTINCT FROM severity."incidentSeverityId"
          AND off."alertSeverityId" IS NOT DISTINCT FROM severity."alertSeverityId"
          AND off."isOptOut" = TRUE
          AND off."deletedAt" IS NULL
    )
    UNION ALL
    SELECT method."_id", shift."ruleType", NULL, NULL, 0
    FROM "unpaged" AS method
    CROSS JOIN (
        VALUES ('When user goes on call'), ('When user goes off call')
    ) AS shift ("ruleType")
)
INSERT INTO public."UserNotificationRule" (
    "version", "projectId", "userId", "ruleType", "incidentSeverityId", "alertSeverityId",
    "userSlackId", "userMicrosoftTeamsId", "userMattermostId", "userWebhookId",
    "notifyAfterMinutes", "createdByActorType"
)
SELECT 1, method."projectId", method."userId", rule."ruleType", rule."incidentSeverityId",
       rule."alertSeverityId",
       CASE WHEN method."channel" = 'Slack' THEN method."_id" END,
       CASE WHEN method."channel" = 'MicrosoftTeams' THEN method."_id" END,
       CASE WHEN method."channel" = 'Mattermost' THEN method."_id" END,
       CASE WHEN method."channel" = 'Webhook' THEN method."_id" END,
       rule."wait", 'System'
FROM "unpaged" AS method
JOIN "rule" AS rule ON rule."methodId" = method."_id";
