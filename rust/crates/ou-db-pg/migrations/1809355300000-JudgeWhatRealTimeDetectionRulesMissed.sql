-- What detection rules with Run in Real Time missed is judged after the update (#16970): the
-- release before failed every job that judges their events. Each of those rules gets the job it
-- gets when it is turned on: what arrived since its last run, up to the last 24 hours, but not
-- before this database first ran a release like this one, as the releases before that judged
-- their events. The jobs wait until the servers of the release before have stopped, and start a
-- second apart. A database without the queue's table never ran such a server.
DO $$
BEGIN
  IF NOT EXISTS (SELECT 1 FROM pg_tables WHERE schemaname = 'public' AND tablename = 'ou_jobs') THEN
    RETURN;
  END IF;
  INSERT INTO public.ou_jobs ("queue", "payload", "max_attempts", "idempotency_key", "available_at")
  SELECT 'Worker',
         jsonb_build_object(
           'jobName', 'DetectionRules:EvaluateRealTime',
           'isScheduledRun', false,
           'dueAt', now() + interval '17 minutes',
           'data', jsonb_build_object(
             'projectId', rule."projectId",
             'ruleId', rule."_id",
             'window', jsonb_build_object(
               'startTime', GREATEST(
                 COALESCE(rule."lastEvaluatedAt", rule."createdAt"),
                 now() - interval '24 hours',
                 (SELECT MIN(migration."appliedAt") FROM public.ou_schema_migrations AS migration)
               ),
               'endTime', now() + interval '15 minutes'
             )
           )
         ),
         1,
         'real-time-handover-' || rule."_id" || '-missed',
         now() + interval '17 minutes' + row_number() OVER (ORDER BY rule."_id") * interval '1 second'
  FROM public."DetectionRule" AS rule
  WHERE rule."isRealTime" = true AND rule."isEnabled" = true AND rule."deletedAt" IS NULL
  ON CONFLICT DO NOTHING;
END
$$;
