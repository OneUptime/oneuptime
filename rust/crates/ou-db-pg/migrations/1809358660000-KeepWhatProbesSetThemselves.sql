-- What the environment of a global probe sets of it each time the probe starts (Probe.setByItsEnvironment,
-- not in the model): 'name', 'description', or both, as it said when it last registered itself. Nobody
-- changes these in the Admin Dashboard or over the API, where the change would last until the probe
-- starts again (#20673). Nothing for a probe that somebody added.
-- A nullable column with no default is added without rewriting the table.
ALTER TABLE public."Probe"
    ADD COLUMN IF NOT EXISTS "setByItsEnvironment" text[];
