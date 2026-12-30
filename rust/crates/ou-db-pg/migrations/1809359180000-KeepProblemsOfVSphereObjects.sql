-- What vCenter itself reports as wrong on each of its hosts, virtual machines, clusters and
-- datastores: how many critical and warning problems, and which, where a probe collects the
-- vCenter (#21623). Until then only a datacenter's row said how many of its hosts and machines
-- have one. Nullable columns with no default are added without rewriting the table, and stay
-- empty until the next report of the agent or the probe.
ALTER TABLE public."VMwareResource"
    ADD COLUMN IF NOT EXISTS "criticalProblemCount" integer,
    ADD COLUMN IF NOT EXISTS "warningProblemCount" integer,
    ADD COLUMN IF NOT EXISTS "problems" jsonb;
