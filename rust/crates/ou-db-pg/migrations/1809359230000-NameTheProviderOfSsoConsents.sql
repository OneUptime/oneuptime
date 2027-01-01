-- On OneUptime's cloud, somebody confirms from their mailbox that a project's single sign-on may sign
-- them in. They confirm one provider of the project now, as it is set up then, and with their account's
-- second step when it has one. A consent from before names none: the worker's ProjectSsoConsents:CarryOver
-- job writes down which provider it is for, where that can be told, and ends the others a day later.
-- The release before this one writes none of these columns. It adds a consent for a project where there
-- is none, and asks whether there is one: more than one of somebody for the same project, which the last
-- index here did not allow, changes neither.
ALTER TABLE public."UserProjectSsoConsent"
    ADD COLUMN IF NOT EXISTS "projectSsoId" uuid,
    ADD COLUMN IF NOT EXISTS "projectOidcId" uuid,
    ADD COLUMN IF NOT EXISTS "providerFingerprint" character varying(100),
    ADD COLUMN IF NOT EXISTS "isSecondStepPassed" boolean DEFAULT false NOT NULL;

DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'FK_13e211f7afba907695ed4f7765c') THEN
        ALTER TABLE public."UserProjectSsoConsent"
            ADD CONSTRAINT "FK_13e211f7afba907695ed4f7765c" FOREIGN KEY ("projectSsoId")
            REFERENCES public."ProjectSSO"("_id") ON DELETE CASCADE ON UPDATE NO ACTION NOT VALID;
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'FK_d46582020dc8b655c826a178e2f') THEN
        ALTER TABLE public."UserProjectSsoConsent"
            ADD CONSTRAINT "FK_d46582020dc8b655c826a178e2f" FOREIGN KEY ("projectOidcId")
            REFERENCES public."ProjectOIDC"("_id") ON DELETE CASCADE ON UPDATE NO ACTION NOT VALID;
    END IF;
END $$;

ALTER TABLE public."UserProjectSsoConsent" VALIDATE CONSTRAINT "FK_13e211f7afba907695ed4f7765c";
ALTER TABLE public."UserProjectSsoConsent" VALIDATE CONSTRAINT "FK_d46582020dc8b655c826a178e2f";

-- Somebody has one consent for each provider.
CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS "IDX_UserProjectSsoConsent_projectSsoId_userId"
    ON public."UserProjectSsoConsent" ("projectSsoId", "userId")
    WHERE "deletedAt" IS NULL;
CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS "IDX_UserProjectSsoConsent_projectOidcId_userId"
    ON public."UserProjectSsoConsent" ("projectOidcId", "userId")
    WHERE "deletedAt" IS NULL;

-- What goes with a deleted provider. Partial: each names one kind.
CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_13e211f7afba907695ed4f7765"
    ON public."UserProjectSsoConsent" ("projectSsoId")
    WHERE "projectSsoId" IS NOT NULL;
CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_d46582020dc8b655c826a178e2"
    ON public."UserProjectSsoConsent" ("projectOidcId")
    WHERE "projectOidcId" IS NOT NULL;

DROP INDEX CONCURRENTLY IF EXISTS public."IDX_UserProjectSsoConsent_userId_projectId";
