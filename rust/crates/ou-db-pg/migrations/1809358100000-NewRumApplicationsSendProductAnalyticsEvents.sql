-- A RUM application starts with product analytics events on. One that was added on the page of a
-- Rust server, or that such a server found from its telemetry, was left with them off (#17171).
-- Those are switched on, so what their visitors do is kept from now on.
--
-- Only what was made since a Rust server first brought this database up to date, and what nobody
-- changed since ("version" counts a row's changes): whoever saved an application's settings saw
-- the switch as it was. An application that an API key, a workflow or an AI client made keeps
-- what it has: its create can have said "off", which looks the same as saying nothing.
UPDATE public."RumApplication"
SET "isProductAnalyticsEnabled" = TRUE,
    "updatedAt" = now()
WHERE "isProductAnalyticsEnabled" = FALSE
  AND "version" = 1
  AND "createdByActorType" IN ('System', 'User')
  AND "createdAt" > (SELECT MIN("appliedAt") FROM public.ou_schema_migrations);
