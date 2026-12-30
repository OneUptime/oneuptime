-- What OneUptime keeps of a pull request that Ask AI opened, its title and its description, is
-- written from the conversation, and is read only by people who may read every incident and alert
-- it carries (#18129). The records this server wrote before it kept which ones those are name
-- none. They are given one that is not there, so that only people who see every private incident
-- and alert of the project read them. A record the Node server wrote says what it carries, and
-- has the pull request's id at its host, which these have not.
UPDATE public."AIAgentTaskPullRequest"
SET "carriedIncidentIds" = '["00000000-0000-0000-0000-000000000000"]'::jsonb
WHERE "aiRunId" IS NULL
  AND "aiAgentId" IS NULL
  AND "pullRequestId" IS NULL
  AND "createdByActorType" IS NULL
  AND "headRefName" LIKE 'oneuptime-ai/%'
  AND "carriedIncidentIds" IS NULL
  AND "carriedAlertIds" IS NULL;
