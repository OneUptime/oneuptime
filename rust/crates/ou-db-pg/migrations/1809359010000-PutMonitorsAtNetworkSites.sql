-- The network site a monitor is at (issue #22009): the site's health counts the monitor's status
-- beside its devices'. No monitor is at one yet, and deleting a site only takes its monitors off it.
ALTER TABLE public."Monitor" ADD COLUMN IF NOT EXISTS "siteId" uuid;
CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_monitor_site" ON public."Monitor" USING btree ("siteId") WHERE ("siteId" IS NOT NULL);
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'FK_82b408bb065f5a90fdc497be74f') THEN
        ALTER TABLE public."Monitor" ADD CONSTRAINT "FK_82b408bb065f5a90fdc497be74f" FOREIGN KEY ("siteId") REFERENCES public."NetworkSite"("_id") ON DELETE SET NULL ON UPDATE NO ACTION NOT VALID;
    END IF;
END $$;
ALTER TABLE public."Monitor" VALIDATE CONSTRAINT "FK_82b408bb065f5a90fdc497be74f";
