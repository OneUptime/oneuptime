-- The lists of a project's incidents, their episodes, security cases and data issues by when they
-- were declared or last seen, for a search that finds little: without an index that holds the
-- project, PostgreSQL reads those of all projects in that order. An index left half built is built
-- again.
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_INCIDENT_PROJECT_DECLARED_AT";
CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_INCIDENT_PROJECT_DECLARED_AT"
    ON public."Incident" ("projectId", "declaredAt");
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_INCIDENT_EPISODE_PROJECT_DECLARED_AT";
CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_INCIDENT_EPISODE_PROJECT_DECLARED_AT"
    ON public."IncidentEpisode" ("projectId", "declaredAt");
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_SECURITY_CASE_PROJECT_LAST_DETECTED_AT";
CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_SECURITY_CASE_PROJECT_LAST_DETECTED_AT"
    ON public."SecurityCase" ("projectId", "lastDetectedAt");
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_DATA_SECURITY_ISSUE_PROJECT_LAST_DETECTED_AT";
CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_DATA_SECURITY_ISSUE_PROJECT_LAST_DETECTED_AT"
    ON public."DataSecurityIssue" ("projectId", "lastDetectedAt");
