-- An insight tells beside its own service what everybody who reads it may read (#18873). What was
-- written into insights before, where a team or an API key reads only by owner or label, is taken
-- out once: how the finding ranked, which others were found with it, and of an error log spike the
-- count of the whole project and the other services. A scan that finds an insight again writes
-- what may be told of these. Which fix belongs to which insight stays.
WITH narrowed AS (
    SELECT "projectId"
    FROM public."TeamPermission"
    WHERE "deletedAt" IS NULL
      AND (("scope" = 'Owned' AND "isBlockPermission" IS NOT TRUE)
           OR "_id" IN (SELECT "teamPermissionId" FROM public."TeamPermissionLabel"))
    UNION
    SELECT "projectId"
    FROM public."ApiKeyPermission"
    WHERE "deletedAt" IS NULL
      AND "_id" IN (SELECT "apiKeyPermissionId" FROM public."ApiKeyPermissionLabel")
),
insight AS (
    SELECT "_id",
           "evidence" -> 'correlation' AS correlation,
           "evidence" -> 'logSpike' AS spike,
           -- The service's own lines, of the services the spike named.
           jsonb_path_query_first(
               "evidence",
               '$.logSpike.topServices[*] ? (@.serviceName == $name)',
               jsonb_build_object('name', "serviceName")
           ) AS own
    FROM public."AIInsight"
    WHERE "projectId" IN (SELECT "projectId" FROM narrowed)
      AND "evidence" ?| ARRAY['impactPriority', 'correlation', 'logSpike']
)
UPDATE public."AIInsight" AS stored
SET "evidence" = (stored."evidence" - ARRAY['impactPriority', 'correlation', 'logSpike'])
        || CASE WHEN jsonb_typeof(insight.correlation) = 'object' THEN
               jsonb_build_object('correlation',
                   jsonb_strip_nulls(jsonb_build_object(
                       'episodeKey', insight.correlation -> 'episodeKey',
                       'isPrimary', insight.correlation -> 'isPrimary',
                       'suppressDuplicateFixDispatch', insight.correlation -> 'suppressDuplicateFixDispatch',
                       'correlatedAt', insight.correlation -> 'correlatedAt'
                   )) || jsonb_build_object(
                       'primaryFingerprint', stored."fingerprint",
                       'correlatedCount', 1,
                       'correlatedTypes', jsonb_build_array(stored."insightType"),
                       'correlatedSummaries', '[]'::jsonb,
                       'unifiedSummary', ''
                   ))
           ELSE '{}'::jsonb END
        || CASE WHEN jsonb_typeof(insight.spike) = 'object' THEN
               jsonb_build_object('logSpike',
                   jsonb_strip_nulls(jsonb_build_object('windowMinutes', insight.spike -> 'windowMinutes'))
                   || jsonb_build_object('topServices',
                       CASE WHEN insight.own IS NULL THEN '[]'::jsonb ELSE jsonb_build_array(insight.own) END))
           ELSE '{}'::jsonb END,
    "title" = CASE
        WHEN stored."insightType" <> 'ErrorLogSpike' THEN stored."title"
        WHEN stored."serviceName" IS NULL THEN 'Error-log spike across the project'
        ELSE left('Error-log spike in ' || stored."serviceName", 500) END,
    "detailMarkdown" = CASE
        WHEN stored."insightType" <> 'ErrorLogSpike' THEN stored."detailMarkdown"
        ELSE '**Error-log spike detected**' || CASE
            WHEN insight.own ->> 'count' IS NULL THEN ''
            ELSE E'\n\n- Error/Fatal logs of the service in the last 60 minutes: ' || (insight.own ->> 'count')
        END END
FROM insight
WHERE stored."_id" = insight."_id";
