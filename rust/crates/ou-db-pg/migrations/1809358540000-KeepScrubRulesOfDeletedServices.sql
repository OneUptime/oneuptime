-- A log or trace scrub rule that is only for one service outlives it (#20395). Telemetry finds its
-- service by name, and a service that is deleted while it still sends some is added back under
-- another id. So a rule of a deleted service keeps the name its telemetry came under, and hides
-- what comes under it from then on (ou_telemetry::scrub_rules). The service that has the name next
-- takes the rule over. The rule goes with its project, or when somebody deletes it.
ALTER TABLE public."LogScrubRule"
    ADD COLUMN IF NOT EXISTS "deletedServiceName" character varying(100);
ALTER TABLE public."TraceScrubRule"
    ADD COLUMN IF NOT EXISTS "deletedServiceName" character varying(100);

-- They deleted the rules of a service with it.
ALTER TABLE public."LogScrubRule" DROP CONSTRAINT IF EXISTS "FK_e21d8142d41e585ea419860bb56";
ALTER TABLE public."TraceScrubRule" DROP CONSTRAINT IF EXISTS "FK_d8851036215e003ce8d6a5a7f1f";

-- The database does it itself, with the write of the service: services are added, renamed and
-- deleted by people, by telemetry and by the release before this one while it is replaced.
CREATE OR REPLACE FUNCTION public."ou_keep_scrub_rules_of_deleted_service"() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    came_under text := COALESCE(NULLIF(OLD."telemetryServiceName", ''), OLD."name");
BEGIN
    -- Telemetry of a service without a name of its own for it may have gone to another service of
    -- that name all along. The rule is not for that one.
    IF EXISTS (
        SELECT 1 FROM public."Service" other
         WHERE other."projectId" = OLD."projectId" AND other."deletedAt" IS NULL
           AND lower(other."telemetryServiceName") = lower(came_under)
    ) THEN
        came_under := NULL;
    END IF;
    UPDATE public."LogScrubRule" SET "deletedServiceName" = came_under
     WHERE "serviceId" = OLD."_id";
    UPDATE public."TraceScrubRule" SET "deletedServiceName" = came_under
     WHERE "serviceId" = OLD."_id";
    RETURN OLD;
END;
$$;

CREATE OR REPLACE FUNCTION public."ou_take_over_scrub_rules_of_deleted_service"() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    comes_under text := lower(COALESCE(NULLIF(NEW."telemetryServiceName", ''), NEW."name"));
BEGIN
    UPDATE public."LogScrubRule" SET "serviceId" = NEW."_id", "deletedServiceName" = NULL
     WHERE "projectId" = NEW."projectId" AND lower("deletedServiceName") = comes_under;
    UPDATE public."TraceScrubRule" SET "serviceId" = NEW."_id", "deletedServiceName" = NULL
     WHERE "projectId" = NEW."projectId" AND lower("deletedServiceName") = comes_under;
    RETURN NEW;
END;
$$;

-- A rule that somebody gives another service, or every service, is no longer the deleted one's.
CREATE OR REPLACE FUNCTION public."ou_forget_deleted_service_of_scrub_rule"() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    NEW."deletedServiceName" := NULL;
    RETURN NEW;
END;
$$;

DROP TRIGGER IF EXISTS "ou_keep_scrub_rules_of_deleted_service" ON public."Service";
CREATE TRIGGER "ou_keep_scrub_rules_of_deleted_service" AFTER DELETE ON public."Service"
    FOR EACH ROW EXECUTE FUNCTION public."ou_keep_scrub_rules_of_deleted_service"();

DROP TRIGGER IF EXISTS "ou_take_over_scrub_rules_of_deleted_service" ON public."Service";
CREATE TRIGGER "ou_take_over_scrub_rules_of_deleted_service"
    AFTER INSERT OR UPDATE OF "telemetryServiceName", "name" ON public."Service"
    FOR EACH ROW EXECUTE FUNCTION public."ou_take_over_scrub_rules_of_deleted_service"();

DROP TRIGGER IF EXISTS "ou_forget_deleted_service_of_scrub_rule" ON public."LogScrubRule";
CREATE TRIGGER "ou_forget_deleted_service_of_scrub_rule"
    BEFORE UPDATE OF "serviceId" ON public."LogScrubRule"
    FOR EACH ROW WHEN (NEW."serviceId" IS DISTINCT FROM OLD."serviceId")
    EXECUTE FUNCTION public."ou_forget_deleted_service_of_scrub_rule"();

DROP TRIGGER IF EXISTS "ou_forget_deleted_service_of_scrub_rule" ON public."TraceScrubRule";
CREATE TRIGGER "ou_forget_deleted_service_of_scrub_rule"
    BEFORE UPDATE OF "serviceId" ON public."TraceScrubRule"
    FOR EACH ROW WHEN (NEW."serviceId" IS DISTINCT FROM OLD."serviceId")
    EXECUTE FUNCTION public."ou_forget_deleted_service_of_scrub_rule"();
