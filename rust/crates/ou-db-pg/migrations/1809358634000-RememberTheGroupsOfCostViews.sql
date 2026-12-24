-- What OneUptime has made the groups of a cost view for so far (CloudCostView.groupsMadeFor, not in
-- the model): {"per": what they are made per, "keys": the tag's values or the teams' IDs}. One of
-- these that has no group any more was deleted by a person, and is not made again (#20683).
-- A nullable column with no default is added without rewriting the table.
ALTER TABLE public."CloudCostView" ADD COLUMN IF NOT EXISTS "groupsMadeFor" jsonb;
