-- The status page subscribers a team added are marked as the team's again (#16948). This server
-- left "isAddedByTeam" false whoever added one, so nobody heard when a subscriber that an API
-- key or a workflow had added unsubscribed. Somebody who signs up on a status page has no
-- creator, and OneUptime itself ('System') writes the row; every other subscriber is the team's.
UPDATE public."StatusPageSubscriber"
SET "isAddedByTeam" = TRUE
WHERE "isAddedByTeam" = FALSE
  AND ("createdByUserId" IS NOT NULL OR "createdByActorType" <> 'System');
