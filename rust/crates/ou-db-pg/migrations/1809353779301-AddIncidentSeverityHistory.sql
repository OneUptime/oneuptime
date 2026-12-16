ALTER TABLE "IncidentFeed" ADD COLUMN IF NOT EXISTS "incidentSeverityChangedFromName" character varying(100);
ALTER TABLE "IncidentFeed" ADD COLUMN IF NOT EXISTS "incidentSeverityChangedToName" character varying(100);
