-- An AI insight asks for attention ('ActionRequired') when it tells of a problem that hurts
-- somebody. What says how something could be watched better is only noted: it is 'Low', and stays
-- 'Detected' (#14366, ou_ai::insight_scan::attention). The open ones of before become what new ones
-- are, unless somebody answered them or a fix is on its way. A function that takes much of the
-- time and always did ('Hot') is such a suggestion too.
UPDATE public."AIInsight"
   SET "status" = 'Detected', "severity" = 'Low'
 WHERE "status" = 'ActionRequired' AND "humanVerdict" IS NULL AND "fixAiRunId" IS NULL
   AND ("severity" = 'Low'
        OR "insightType" IN ('ExceptionMissingStackTrace', 'LogNoisyPattern',
                             'MetricHighCardinality', 'MetricHistogramBuckets')
        OR ("insightType" = 'ProfileHotspot' AND "evidence" -> 'profile' ->> 'reason' = 'Hot'));
