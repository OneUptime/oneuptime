-- The incidents, alerts and episodes of a project that one person acknowledged, for the filter of
-- their lists. A filter by a person is left to an index that holds the project too, so that one
-- takes the place of the index that holds the person alone. An index left half built is built
-- again, and the old ones go once the new ones are there.
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_INCIDENT_PROJECT_ACKNOWLEDGED_BY";
CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_INCIDENT_PROJECT_ACKNOWLEDGED_BY"
    ON public."Incident" ("projectId", "acknowledgedByUserId");
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ALERT_PROJECT_ACKNOWLEDGED_BY";
CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_ALERT_PROJECT_ACKNOWLEDGED_BY"
    ON public."Alert" ("projectId", "acknowledgedByUserId");
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_INCIDENT_EPISODE_PROJECT_ACKNOWLEDGED_BY";
CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_INCIDENT_EPISODE_PROJECT_ACKNOWLEDGED_BY"
    ON public."IncidentEpisode" ("projectId", "acknowledgedByUserId");
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ALERT_EPISODE_PROJECT_ACKNOWLEDGED_BY";
CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_ALERT_EPISODE_PROJECT_ACKNOWLEDGED_BY"
    ON public."AlertEpisode" ("projectId", "acknowledgedByUserId");
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_INCIDENT_ACKNOWLEDGED_BY";
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ALERT_ACKNOWLEDGED_BY";
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_INCIDENT_EPISODE_ACKNOWLEDGED_BY";
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ALERT_EPISODE_ACKNOWLEDGED_BY";
