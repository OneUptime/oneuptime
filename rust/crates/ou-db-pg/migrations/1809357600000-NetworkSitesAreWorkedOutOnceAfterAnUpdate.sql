-- What happened to the devices of a network site while its server was updated told the site
-- nothing, and it would show what it was for up to twelve hours (#17026). Each site's status is
-- worked out once more: when the servers of the release before have stopped, and the probes have
-- polled its devices again.
UPDATE public."NetworkSite"
SET "nextRollupDueAt" = now() + interval '15 minutes'
WHERE "deletedAt" IS NULL AND "nextRollupDueAt" > now() + interval '15 minutes';
