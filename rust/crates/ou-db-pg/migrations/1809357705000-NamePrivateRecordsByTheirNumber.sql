-- A private incident, alert or episode is named by its number alone wherever people read of it who
-- may not open it (#18807). Rows stored earlier are brought to that form here.

-- Why its monitors changed their status, on their timeline and in their feed: the number, and not
-- its root cause or the check that found it. An event is the incident's own when it says its root
-- cause, or starts when the incident was declared, on a monitor of it and in the status it asks for.
WITH "told" AS (
    SELECT "event"."_id", "event"."monitorId", "event"."rootCause",
           'Status was changed because Incident '
               || COALESCE(NULLIF("incident"."incidentNumberWithPrefix", ''),
                           '#' || "incident"."incidentNumber"::text, '')
               || ' was created.' AS "sentence"
    FROM public."Incident" AS "incident"
    JOIN public."IncidentMonitor" AS "held" ON "held"."incidentId" = "incident"."_id"
    JOIN public."MonitorStatusTimeline" AS "event"
      ON "event"."monitorId" = "held"."monitorId"
     AND "event"."monitorStatusId" = "incident"."changeMonitorStatusToId"
    WHERE "incident"."isPrivate"
      AND ("event"."rootCause" = NULLIF("incident"."rootCause", '')
           OR "event"."startsAt" = "incident"."declaredAt")
), "entries" AS (
    UPDATE public."MonitorFeed" AS "entry"
    SET "moreInformationInMarkdown" = '**Cause:**' || E'\n    ' || "told"."sentence"
    FROM "told"
    WHERE "entry"."monitorId" = "told"."monitorId"
      AND "entry"."monitorFeedEventType" = 'MonitorStatusChanged'
      AND "told"."rootCause" <> ''
      AND regexp_replace("entry"."moreInformationInMarkdown", '^\*\*Cause:\*\*\s*', '')
          = ltrim("told"."rootCause", E' \t\r\n')
)
UPDATE public."MonitorStatusTimeline" AS "event"
SET "rootCause" = "told"."sentence", "statusChangeLog" = NULL
FROM "told"
WHERE "event"."_id" = "told"."_id";

-- The runbooks that its fixes were saved as, their runs and the fixes that ran them again: a name
-- with the number. A name or a description that somebody wrote anew stays.
WITH "saved" AS (
    SELECT "runbook"."_id", "subject"."named",
           LEFT('Fix: ' || "subject"."named", 90)
               || CASE WHEN "subject"."place" > 1 THEN ' (' || "subject"."place" || ')' ELSE '' END
               AS "name"
    FROM (
        SELECT "fix"."savedAsRunbookId",
               'private ' || "record"."kind" || COALESCE(' ' || "record"."number", '') AS "named",
               row_number() OVER (PARTITION BY "record"."_id"
                                  ORDER BY "fix"."createdAt", "fix"."_id") AS "place"
        FROM public."AutoRemediationSuggestion" AS "fix"
        JOIN (
            SELECT 'incident' AS "kind", "_id",
                   COALESCE(NULLIF("incidentNumberWithPrefix", ''),
                            '#' || "incidentNumber"::text) AS "number"
            FROM public."Incident" WHERE "isPrivate"
            UNION ALL
            SELECT 'alert', "_id",
                   COALESCE(NULLIF("alertNumberWithPrefix", ''), '#' || "alertNumber"::text)
            FROM public."Alert" WHERE "isPrivate"
        ) AS "record" ON "record"."_id" = COALESCE("fix"."incidentId", "fix"."alertId")
        WHERE "fix"."savedAsRunbookId" IS NOT NULL
    ) AS "subject"
    JOIN public."Runbook" AS "runbook" ON "runbook"."_id" = "subject"."savedAsRunbookId"
), "runbooks" AS (
    UPDATE public."Runbook" AS "runbook"
    SET "name" = CASE WHEN "runbook"."name" LIKE 'Fix: %' THEN "saved"."name"
                      ELSE "runbook"."name" END,
        "slug" = 'fix-' || "runbook"."_id"::text,
        "description" = CASE
            WHEN "runbook"."description" LIKE 'Written from the fix OneUptime AI ran for %' THEN LEFT(
                'Written from the fix OneUptime AI ran for ' || "saved"."named" || COALESCE(
                    substring("runbook"."description"
                              FROM ', which was verified when it recovered\..*$'),
                    ', which was verified when it recovered. Turned off until someone reviews each step and turns it on.'),
                500)
            ELSE "runbook"."description" END
    FROM "saved"
    WHERE "runbook"."_id" = "saved"."_id"
), "runs" AS (
    UPDATE public."RunbookExecution" AS "run"
    SET "runbookNameSnapshot" = "saved"."name"
    FROM "saved"
    WHERE "run"."runbookId" = "saved"."_id" AND "run"."runbookNameSnapshot" LIKE 'Fix: %'
)
UPDATE public."AutoRemediationSuggestion" AS "fix"
SET "runbookNameSnapshot" = "saved"."name"
FROM "saved"
WHERE "fix"."runbookId" = "saved"."_id" AND "fix"."runbookNameSnapshot" LIKE 'Fix: %';

-- Why a change of OneUptime AI was held back while a critical incident was open, on the feeds of
-- other incidents and alerts and in the plans of their fixes: that one was, and not which. The
-- reason names the incident by the title it had then, so this is done for each project that has a
-- private incident.
UPDATE public."IncidentFeed" AS "entry"
SET "feedInfoInMarkdown" = regexp_replace("entry"."feedInfoInMarkdown",
        '(during active critical incident freeze) \\?\(.*\)(\.($|: nothing runs until ))', '\1\2')
WHERE "entry"."feedInfoInMarkdown" LIKE '%during active critical incident freeze %'
  AND EXISTS (SELECT 1 FROM public."Incident" AS "incident"
              WHERE "incident"."projectId" = "entry"."projectId" AND "incident"."isPrivate");

UPDATE public."AlertFeed" AS "entry"
SET "feedInfoInMarkdown" = regexp_replace("entry"."feedInfoInMarkdown",
        '(during active critical incident freeze) \\?\(.*\)(\.($|: nothing runs until ))', '\1\2')
WHERE "entry"."feedInfoInMarkdown" LIKE '%during active critical incident freeze %'
  AND EXISTS (SELECT 1 FROM public."Incident" AS "incident"
              WHERE "incident"."projectId" = "entry"."projectId" AND "incident"."isPrivate");

UPDATE public."AutoRemediationSuggestion" AS "fix"
SET "mcpToolCallPlan" = regexp_replace("fix"."mcpToolCallPlan"::text,
        '(during active critical incident freeze) \(([^"\\]|\\.)*\)\."', '\1."', 'g')::jsonb
WHERE "fix"."mcpToolCallPlan"::text LIKE '%during active critical incident freeze (%'
  AND EXISTS (SELECT 1 FROM public."Incident" AS "incident"
              WHERE "incident"."projectId" = "fix"."projectId" AND "incident"."isPrivate");

-- What a check says that is kept with an incident, an alert or a change of a status: which records
-- it opened, resolved or found open. A private one goes by its number there, in the words that the
-- monitor's log has for it. A check names records of its own monitor only, so of each monitor that
-- has private ones the rows since the first of these are read.
WITH "private" AS (
    SELECT "record"."_id"::text AS "id", "held"."monitorId", "record"."createdAt",
           'Incident' AS "kind",
           COALESCE(NULLIF("record"."incidentNumberWithPrefix", ''),
                    '#' || "record"."incidentNumber"::text) AS "number"
    FROM public."Incident" AS "record"
    JOIN public."IncidentMonitor" AS "held" ON "held"."incidentId" = "record"."_id"
    WHERE "record"."isPrivate"
    UNION ALL
    SELECT "_id"::text, "monitorId", "createdAt", 'Alert',
           COALESCE(NULLIF("alertNumberWithPrefix", ''), '#' || "alertNumber"::text)
    FROM public."Alert"
    WHERE "isPrivate" AND "monitorId" IS NOT NULL
), "named" AS (
    SELECT DISTINCT "id",
           'private ' || lower("kind") || COALESCE(' ' || "number", '') AS "name",
           CASE WHEN "number" IS NULL
                THEN jsonb_build_object('term', 'Private ' || "kind", 'inSentence', TRUE)
                ELSE jsonb_build_object(
                    'template', '{{what}} {{number}}',
                    'values', jsonb_build_object(
                        'what', jsonb_build_object('term', 'Private ' || "kind", 'inSentence', TRUE),
                        'number', "number"))
           END AS "sentence"
    FROM "private"
), "since" AS (
    SELECT "monitorId", min("createdAt") AS "at" FROM "private" GROUP BY "monitorId"
), "kept" AS (
    SELECT 'MonitorStatusTimeline' AS "table", "change"."_id", "change"."statusChangeLog" AS "check"
    FROM public."MonitorStatusTimeline" AS "change"
    JOIN "since" ON "since"."monitorId" = "change"."monitorId"
    WHERE "change"."createdAt" >= "since"."at"
    UNION ALL
    SELECT 'Alert', "record"."_id", "record"."createdStateLog"
    FROM public."Alert" AS "record"
    JOIN "since" ON "since"."monitorId" = "record"."monitorId"
    WHERE "record"."createdAt" >= "since"."at"
    UNION ALL
    SELECT 'AlertStateTimeline', "change"."_id", "change"."stateChangeLog"
    FROM public."AlertStateTimeline" AS "change"
    JOIN public."Alert" AS "record" ON "record"."_id" = "change"."alertId"
    JOIN "since" ON "since"."monitorId" = "record"."monitorId"
    WHERE "change"."createdAt" >= "since"."at"
    UNION ALL
    SELECT 'Incident', "record"."_id", "record"."createdStateLog"
    FROM public."Incident" AS "record"
    WHERE EXISTS (
        SELECT 1 FROM public."IncidentMonitor" AS "held"
        JOIN "since" ON "since"."monitorId" = "held"."monitorId"
        WHERE "held"."incidentId" = "record"."_id" AND "record"."createdAt" >= "since"."at")
    UNION ALL
    SELECT 'IncidentStateTimeline', "change"."_id", "change"."stateChangeLog"
    FROM public."IncidentStateTimeline" AS "change"
    WHERE EXISTS (
        SELECT 1 FROM public."IncidentMonitor" AS "held"
        JOIN "since" ON "since"."monitorId" = "held"."monitorId"
        WHERE "held"."incidentId" = "change"."incidentId" AND "change"."createdAt" >= "since"."at")
), "told" AS (
    SELECT "kept"."table", "kept"."_id",
           jsonb_set("kept"."check", '{evaluationSummary,events}', "list"."events") AS "check"
    FROM "kept"
    CROSS JOIN LATERAL (
        SELECT count("named"."id") AS "private", jsonb_agg(
            CASE WHEN "named"."id" IS NULL
                      OR COALESCE(strpos("one"."event" ->> 'title', ': '), 0) = 0
                 THEN "one"."event"
                 ELSE "one"."event"
                     || jsonb_build_object('title', split_part("one"."event" ->> 'title', ': ', 1)
                                                    || ': ' || "named"."name")
                     || CASE WHEN jsonb_typeof("one"."event" -> 'titleSentence') = 'object'
                             THEN jsonb_build_object('titleSentence', jsonb_set(
                                 "one"."event" -> 'titleSentence', '{values,title}',
                                 "named"."sentence", FALSE))
                             ELSE '{}' END
            END ORDER BY "one"."place") AS "events"
        FROM jsonb_array_elements(
            CASE WHEN jsonb_typeof("kept"."check" #> '{evaluationSummary,events}') = 'array'
                 THEN "kept"."check" #> '{evaluationSummary,events}' END
        ) WITH ORDINALITY AS "one"("event", "place")
        LEFT JOIN "named" ON "named"."id" = COALESCE("one"."event" ->> 'relatedIncidentId',
                                                     "one"."event" ->> 'relatedAlertId')
    ) AS "list"
    WHERE "list"."private" > 0
), "statuses" AS (
    UPDATE public."MonitorStatusTimeline" AS "row" SET "statusChangeLog" = "told"."check"
    FROM "told" WHERE "told"."table" = 'MonitorStatusTimeline' AND "told"."_id" = "row"."_id"
), "alerts" AS (
    UPDATE public."Alert" AS "row" SET "createdStateLog" = "told"."check"
    FROM "told" WHERE "told"."table" = 'Alert' AND "told"."_id" = "row"."_id"
), "changes of alerts" AS (
    UPDATE public."AlertStateTimeline" AS "row" SET "stateChangeLog" = "told"."check"
    FROM "told" WHERE "told"."table" = 'AlertStateTimeline' AND "told"."_id" = "row"."_id"
), "incidents" AS (
    UPDATE public."Incident" AS "row" SET "createdStateLog" = "told"."check"
    FROM "told" WHERE "told"."table" = 'Incident' AND "told"."_id" = "row"."_id"
)
UPDATE public."IncidentStateTimeline" AS "row" SET "stateChangeLog" = "told"."check"
FROM "told" WHERE "told"."table" = 'IncidentStateTimeline' AND "told"."_id" = "row"."_id";
