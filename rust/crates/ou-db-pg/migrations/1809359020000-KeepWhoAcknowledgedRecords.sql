-- Who acknowledged an incident, an alert or an episode, and when, so that their lists show it and
-- find those of one person without reading a state timeline for each row (#21627). The server
-- writes them with each change of state. Those of the records there are already are filled in by
-- the job that keeps records in step with their timelines (Incident:KeepCurrentStateConsistent),
-- which runs each time a server starts.
-- Nullable columns with no default are added without rewriting the tables.
ALTER TABLE public."Incident"
    ADD COLUMN IF NOT EXISTS "acknowledgedAt" timestamp with time zone,
    ADD COLUMN IF NOT EXISTS "acknowledgedByUserId" uuid,
    ADD COLUMN IF NOT EXISTS "acknowledgedByActorType" character varying(100);
ALTER TABLE public."Alert"
    ADD COLUMN IF NOT EXISTS "acknowledgedAt" timestamp with time zone,
    ADD COLUMN IF NOT EXISTS "acknowledgedByUserId" uuid,
    ADD COLUMN IF NOT EXISTS "acknowledgedByActorType" character varying(100);
ALTER TABLE public."IncidentEpisode"
    ADD COLUMN IF NOT EXISTS "acknowledgedAt" timestamp with time zone,
    ADD COLUMN IF NOT EXISTS "acknowledgedByUserId" uuid,
    ADD COLUMN IF NOT EXISTS "acknowledgedByActorType" character varying(100);
ALTER TABLE public."AlertEpisode"
    ADD COLUMN IF NOT EXISTS "acknowledgedAt" timestamp with time zone,
    ADD COLUMN IF NOT EXISTS "acknowledgedByUserId" uuid,
    ADD COLUMN IF NOT EXISTS "acknowledgedByActorType" character varying(100);
