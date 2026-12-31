-- Whether an email subscriber of a status page gets its uptime report
-- (StatusPageSubscriber.isSubscribedToReports), and what a new one gets when nobody chooses for them
-- (StatusPage.sendReportsToNewSubscribers) (#12474).
-- Both start on. So everyone who is subscribed goes on getting the reports they get now, whatever
-- event types they picked and whoever added them, as does everyone the release before this one adds
-- while this one is rolled out.
-- A column with a constant default is added without rewriting the table.
ALTER TABLE public."StatusPage"
    ADD COLUMN IF NOT EXISTS "sendReportsToNewSubscribers" boolean DEFAULT true NOT NULL;

ALTER TABLE public."StatusPageSubscriber"
    ADD COLUMN IF NOT EXISTS "isSubscribedToReports" boolean DEFAULT true NOT NULL;
