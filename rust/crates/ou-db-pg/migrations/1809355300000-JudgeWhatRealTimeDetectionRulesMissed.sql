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
  PERFORM 1;
END
$$;
