-- Post-18.7.0 TypeORM migration (#13784) bridged for upgrades from OneUptime 18.7.0 (#14395).
ALTER TABLE public."IncidentPostmortemDocument" ADD COLUMN IF NOT EXISTS "mentionedByUserIds" jsonb;
