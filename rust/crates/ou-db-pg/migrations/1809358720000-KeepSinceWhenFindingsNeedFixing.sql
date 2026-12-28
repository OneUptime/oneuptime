-- The check that found what OneUptime Health lists something to fix, when it was not before
-- (InstanceHealthFindingPeriod.fixSince, not in the model): the reminder and the all-clear to the
-- master admins count from it, not from when there was first something to watch (#20917). Empty for a
-- period that opened before this release: they count from when it opened, as they did.
-- A nullable column with no default is added without rewriting the table.
ALTER TABLE public."InstanceHealthFindingPeriod"
    ADD COLUMN IF NOT EXISTS "fixSince" timestamp with time zone;
