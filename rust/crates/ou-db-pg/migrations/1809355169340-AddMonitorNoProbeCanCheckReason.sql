-- Why none of a synthetic monitor's probes can check it (Monitor.noProbeCanCheckReason,
-- ou_workers::executors::monitors): empty for every monitor until a probe says it has no
-- browser. A nullable column with no default is added without rewriting the table.
ALTER TABLE public."Monitor" ADD COLUMN IF NOT EXISTS "noProbeCanCheckReason" text;
