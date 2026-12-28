-- A monitor of a host, a cluster or a vCenter holds the id of what it watches, so that it goes on
-- when somebody renames that. This server stored the steps as they were sent, without it (#17367).
-- Where it has run before, which its own job queue shows, the data migration that ties these
-- monitors to what they name, which ran before on every database that comes from Node, runs once
-- more.
DELETE FROM public."DataMigrations"
WHERE "name" = 'BindInfrastructureMonitorSteps'
  AND to_regclass('public.ou_jobs') IS NOT NULL;
